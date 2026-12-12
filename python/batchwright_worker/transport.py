"""Framed worker transports for stdio and private TCP/TLS sessions."""

from __future__ import annotations

import hmac
import socket
import ssl
from abc import ABC, abstractmethod
from typing import BinaryIO

from batchwright_worker.config import TlsSection
from batchwright_worker.rpc import (
    DEFAULT_MAX_FRAME_BYTES,
    ConnectionClosed,
    EmptyFrame,
    FrameTooLarge,
    ProtocolError,
)

AUTH_PREFIX = b"BATCHWRIGHT-AUTH "
MAX_AUTH_LINE_BYTES = 512


class TransportError(ProtocolError):
    """The transport could not establish or maintain a frame stream."""


class AuthenticationError(TransportError):
    """The optional bearer-token handshake failed."""


class FrameTransport(ABC):
    @abstractmethod
    def read_frame(self, max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES) -> bytes: ...

    @abstractmethod
    def write_frame(
        self,
        payload: bytes,
        max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES,
    ) -> None: ...

    @abstractmethod
    def close(self) -> None: ...


def _read_exact(stream: BinaryIO, size: int) -> bytes:
    chunks: list[bytes] = []
    remaining = size

    while remaining:
        chunk = stream.read(remaining)
        if not chunk:
            if not chunks:
                raise ConnectionClosed("transport closed")
            raise TransportError("transport ended inside a frame")
        chunks.append(chunk)
        remaining -= len(chunk)

    return b"".join(chunks)


class StreamTransport(FrameTransport):
    """Length-prefixed frames over independent binary streams."""

    def __init__(self, reader: BinaryIO, writer: BinaryIO) -> None:
        self._reader = reader
        self._writer = writer
        self._closed = False

    def read_frame(self, max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES) -> bytes:
        length = _read_exact(self._reader, 4)
        size = int.from_bytes(length, "big")
        if size == 0:
            raise EmptyFrame("zero-length frame")

        if size > max_frame_bytes:
            raise FrameTooLarge(f"frame length {size} exceeds maximum {max_frame_bytes}")

        return _read_exact(self._reader, size)

    def write_frame(self, payload: bytes, max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES) -> None:  # noqa: E501
        if not payload:
            raise EmptyFrame("zero-length frame")

        if len(payload) > max_frame_bytes:
            raise FrameTooLarge(f"frame length {len(payload)} exceeds maximum {max_frame_bytes}")

        self._writer.write(len(payload).to_bytes(4, "big"))
        self._writer.write(payload)
        self._writer.flush()

    def close(self) -> None:
        if self._closed:
            return

        self._closed = True
        for stream in (self._reader, self._writer):
            try:
                stream.close()
            except OSError:
                pass


class StdioTransport(StreamTransport):
    """Worker stdio transport."""


class TcpTransport(StreamTransport):
    """A TCP/TLS session with an optional bearer-token prelude."""

    def __init__(
        self,
        socket_value: socket.socket,
        reader: BinaryIO,
        writer: BinaryIO,
    ) -> None:
        super().__init__(reader, writer)
        self._socket = socket_value

    @classmethod
    def connect(
        cls,
        host: str,
        port: int,
        *,
        tls: TlsSection | None = None,
        auth_token: str | None = None,
        connect_timeout: float = 5.0,
    ) -> TcpTransport:
        raw = socket.create_connection((host, port), timeout=connect_timeout)
        raw.settimeout(None)

        try:
            if tls is not None:
                context = ssl.create_default_context(cafile=tls.client_ca_path or None)
                if tls.client_ca_path is None:
                    context.check_hostname = False
                if tls.cert_path and tls.key_path:
                    context.load_cert_chain(tls.cert_path, tls.key_path)
                raw = context.wrap_socket(raw, server_hostname=host)

            if auth_token:
                _client_auth(raw, auth_token)

            return cls(raw, raw.makefile("rb", buffering=0), raw.makefile("wb", buffering=0))
        except Exception:
            raw.close()
            raise

    @classmethod
    def accept(
        cls,
        listener: socket.socket,
        *,
        tls: TlsSection | None = None,
        auth_token: str | None = None,
    ) -> TcpTransport:
        raw, _peer = listener.accept()

        try:
            if tls is not None:
                context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                context.load_cert_chain(tls.cert_path, tls.key_path)
                if tls.client_ca_path:
                    context.load_verify_locations(tls.client_ca_path)
                    context.verify_mode = ssl.CERT_REQUIRED
                raw = context.wrap_socket(raw, server_side=True)

            if auth_token is not None:
                _server_auth(raw, auth_token)

            return cls(raw, raw.makefile("rb", buffering=0), raw.makefile("wb", buffering=0))
        except Exception:
            raw.close()
            raise

    def close(self) -> None:
        super().close()
        try:
            self._socket.close()
        except OSError:
            pass


def listen(
    listen_addr: str,
    *,
    tls: TlsSection | None = None,
) -> socket.socket:
    """Bind a listener. TLS is configured per accepted connection."""
    host, _, port_text = listen_addr.rpartition(":")
    if not host or not port_text:
        raise TransportError(f"invalid listen address: {listen_addr}")

    try:
        port = int(port_text)
    except ValueError as exc:
        raise TransportError(f"invalid listen port: {listen_addr}") from exc

    if tls is not None:
        # Validate files now rather than after a client connects.
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(tls.cert_path, tls.key_path)

    infos = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM, flags=socket.AI_PASSIVE)
    last_error: OSError | None = None

    for family, socktype, proto, _canonname, address in infos:
        listener = socket.socket(family, socktype, proto)

        try:
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(address)
            listener.listen(1)
            return listener
        except OSError as exc:
            last_error = exc
            listener.close()
    raise TransportError(f"cannot listen on {listen_addr}: {last_error}")


def _client_auth(stream: socket.socket, token: str) -> None:
    stream.sendall(AUTH_PREFIX + token.encode() + b"\n")

    line = _read_auth_line(stream)
    if line != "OK":
        raise AuthenticationError("worker rejected authentication")


def _server_auth(stream: socket.socket, expected: str) -> None:
    line = _read_auth_line(stream)
    prefix = AUTH_PREFIX.decode()
    if not line.startswith(prefix):
        stream.sendall(b"ERR\n")
        raise AuthenticationError("missing authentication line")
    received = line[len(prefix) :]
    if not hmac.compare_digest(received, expected):
        stream.sendall(b"ERR\n")
        raise AuthenticationError("invalid authentication token")

    stream.sendall(b"OK\n")


def _read_auth_line(stream: socket.socket) -> str:
    data = bytearray()

    while len(data) < MAX_AUTH_LINE_BYTES:
        byte = stream.recv(1)
        if not byte:
            raise AuthenticationError("connection closed during authentication")

        if byte == b"\n":
            try:
                return data.decode()
            except UnicodeDecodeError as exc:
                raise AuthenticationError("authentication line is not UTF-8") from exc

        data.extend(byte)

    raise AuthenticationError("authentication line is too long")


__all__ = [
    "AuthenticationError",
    "FrameTransport",
    "StdioTransport",
    "StreamTransport",
    "TcpTransport",
    "TransportError",
    "listen",
]
