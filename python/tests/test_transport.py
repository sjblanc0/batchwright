from __future__ import annotations

import io
import socket
import subprocess
import threading
from pathlib import Path

import pytest
from batchwright_worker.config import TlsSection
from batchwright_worker.rpc import EmptyFrame, FrameTooLarge
from batchwright_worker.transport import (
    AuthenticationError,
    StreamTransport,
    TcpTransport,
    listen,
)


def test_stream_transport_round_trip() -> None:
    import os

    first_read, first_write = os.pipe()
    second_read, second_write = os.pipe()

    with (
        os.fdopen(first_read, "rb", buffering=0) as first_reader,
        os.fdopen(first_write, "wb", buffering=0) as first_writer,
        os.fdopen(second_read, "rb", buffering=0) as second_reader,
        os.fdopen(second_write, "wb", buffering=0) as second_writer,
    ):
        sender = StreamTransport(first_reader, second_writer)
        receiver = StreamTransport(second_reader, first_writer)

        sender.write_frame(b"hello")
        assert receiver.read_frame() == b"hello"


def test_stream_rejects_empty_and_oversized_frames() -> None:
    stream = StreamTransport(io.BytesIO(b"\x00\x00\x00\x00"), io.BytesIO())

    with pytest.raises(EmptyFrame):
        stream.read_frame()

    stream = StreamTransport(io.BytesIO((9).to_bytes(4, "big")), io.BytesIO())

    with pytest.raises(FrameTooLarge):
        stream.read_frame(max_frame_bytes=8)


def _server(
    listener: socket.socket,
    *,
    tls: TlsSection | None = None,
    token: str | None = None,
    errors: list[BaseException],
) -> None:
    try:
        transport = TcpTransport.accept(listener, tls=tls, auth_token=token)

        try:
            payload = transport.read_frame()
            transport.write_frame(payload)
        finally:
            transport.close()

    except BaseException as exc:  # noqa: BLE001 - propagate to the test thread
        errors.append(exc)


def test_tcp_round_trip_with_auth() -> None:
    listener = listen("127.0.0.1:0")
    port = listener.getsockname()[1]
    errors: list[BaseException] = []

    thread = threading.Thread(
        target=_server,
        args=(listener,),
        kwargs={"token": "secret", "errors": errors},
    )
    thread.start()

    try:
        client = TcpTransport.connect("127.0.0.1", port, auth_token="secret")
        try:
            client.write_frame(b"over-tcp")
            assert client.read_frame() == b"over-tcp"
        finally:
            client.close()
    finally:
        listener.close()
        thread.join(timeout=5)
    assert not thread.is_alive()

    assert errors == []


def test_tcp_rejects_wrong_token() -> None:
    listener = listen("127.0.0.1:0")
    port = listener.getsockname()[1]
    errors: list[BaseException] = []

    thread = threading.Thread(
        target=_server,
        args=(listener,),
        kwargs={"token": "secret", "errors": errors},
    )
    thread.start()

    try:
        with pytest.raises(AuthenticationError):
            TcpTransport.connect("127.0.0.1", port, auth_token="wrong")
    finally:
        listener.close()
        thread.join(timeout=5)
    assert thread.is_alive() is False

    assert len(errors) == 1


def _certificates(tmp_path: Path) -> TlsSection:
    cert = tmp_path / "cert.pem"
    key = tmp_path / "key.pem"

    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            str(key),
            "-out",
            str(cert),
            "-days",
            "1",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost,IP:127.0.0.1",
        ],
        check=True,
        capture_output=True,
    )

    return TlsSection(cert_path=str(cert), key_path=str(key))


def test_tls_round_trip(tmp_path: Path) -> None:
    tls = _certificates(tmp_path)
    listener = listen("127.0.0.1:0", tls=tls)
    port = listener.getsockname()[1]
    errors: list[BaseException] = []

    thread = threading.Thread(
        target=_server,
        args=(listener,),
        kwargs={"tls": tls, "errors": errors},
    )
    thread.start()

    try:
        client = TcpTransport.connect(
            "127.0.0.1",
            port,
            tls=TlsSection(
                cert_path=tls.cert_path,
                key_path=tls.key_path,
                client_ca_path=tls.cert_path,
            ),
        )
        try:
            client.write_frame(b"over-tls")
            assert client.read_frame() == b"over-tls"
        finally:
            client.close()
    finally:
        listener.close()
        thread.join(timeout=5)
    assert not thread.is_alive()

    assert errors == []
