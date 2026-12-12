"""Exercise the real worker over stdio, TCP, and TLS transports."""

from __future__ import annotations

import os
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Any

from batchwright_worker import rpc
from batchwright_worker.config import TlsSection
from batchwright_worker.transport import FrameTransport, StdioTransport, TcpTransport
from fixtures import build_fixture_model


def runfile(path: str) -> Path:
    srcdir = Path(os.environ["TEST_SRCDIR"])
    workspace = os.environ["TEST_WORKSPACE"]
    return srcdir / workspace / path


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = int(sock.getsockname()[1])
    sock.close()
    return port


def worker_config(
    directory: Path,
    fixture,
    *,
    transport: str,
    listen: str | None = None,
    tls: bool = False,
    auth: bool = False,
) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    lines = [
        "model:",
        f"  id: {fixture.model_id}",
        f"  path: {fixture.path}",
        "  device: cpu",
        "  dtype: float32",
        f"  max_model_len: {fixture.max_model_len}",
        "runtime:",
        "  cache:",
        "    max_sequences: 2",
        "    max_tokens: 64",
        "transport:",
        f"  kind: {transport}",
    ]

    if listen is not None:
        lines.append(f"  listen: {listen}")

    if tls:
        cert = directory / "cert.pem"
        key = directory / "key.pem"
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
        lines.extend(
            [
                "  tls:",
                f"    cert_path: {cert}",
                f"    key_path: {key}",
            ]
        )

    if auth:
        lines.append("  auth_token_env: WORKER_TOKEN")

    path = directory / "worker.yaml"
    path.write_text("\n".join(lines) + "\n")

    return path


def hello(fixture, model_id: str | None = None) -> Any:
    envelope = rpc.new_envelope(model_id=model_id or fixture.model_id)

    payload = envelope.init("hello")
    payload.modelId = model_id or fixture.model_id
    payload.modelPath = ""
    payload.device = ""
    payload.dtype = ""
    payload.maxModelLen = fixture.max_model_len

    return envelope


def generate(fixture, request_id: int) -> Any:
    envelope = rpc.new_envelope(
        request_id=request_id,
        sequence_id=request_id,
        model_id=fixture.model_id,
    )

    payload = envelope.init("generate")
    payload.prompt = "Hello"
    payload.maxTokens = 3
    payload.temperature = 0.0
    payload.topP = 1.0
    payload.hasSeed = False

    return envelope


def send(transport: FrameTransport, envelope: Any) -> None:
    transport.write_frame(envelope.to_bytes())


def read_until_terminal(transport: FrameTransport, request_id: int) -> list[str]:
    kinds: list[str] = []

    while True:
        with rpc.read_envelope_payload(transport.read_frame()) as envelope:
            if int(envelope.requestId) != request_id:
                raise AssertionError(
                    f"unexpected request ID {int(envelope.requestId)} for {request_id}"
                )
            kind = envelope.which()
            kinds.append(kind)
            if kind in {"finished", "cancelled", "error"}:
                return kinds


def start_worker(config: Path, env: dict[str, str] | None = None) -> subprocess.Popen[bytes]:
    return subprocess.Popen(
        [str(runfile("python/worker")), "serve", "--config", str(config)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
        env={**os.environ, **(env or {})},
    )


def exercise(transport: FrameTransport, fixture) -> None:
    send(transport, hello(fixture))
    with rpc.read_envelope_payload(transport.read_frame()) as ready:
        assert ready.which() == "ready"
        assert str(ready.ready.modelId) == fixture.model_id

    send(transport, generate(fixture, 1))
    kinds = read_until_terminal(transport, 1)

    assert kinds[-1] == "finished", kinds
    assert any(kind == "token" for kind in kinds), kinds


def stdio_case(directory: Path, fixture) -> None:
    config = worker_config(directory, fixture, transport="stdio")

    process = start_worker(config)
    assert process.stdin is not None and process.stdout is not None

    transport = StdioTransport(process.stdout, process.stdin)

    try:
        exercise(transport, fixture)
    finally:
        envelope = rpc.new_envelope()
        envelope.init("shutdown")

        send(transport, envelope)
        process.wait(timeout=30)


def tcp_case(directory: Path, fixture, *, tls: bool, auth: bool) -> None:
    port = free_port()

    config = worker_config(
        directory,
        fixture,
        transport="tcp",
        listen=f"127.0.0.1:{port}",
        tls=tls,
        auth=auth,
    )
    env = {"WORKER_TOKEN": "secret"} if auth else None

    process = start_worker(config, env)

    tls_section = None
    if tls:
        cert = directory / "cert.pem"
        key = directory / "key.pem"
        tls_section = TlsSection(cert_path=str(cert), key_path=str(key), client_ca_path=str(cert))

    try:
        deadline = time.monotonic() + 20
        last_error: Exception | None = None

        while time.monotonic() < deadline:
            try:
                transport = TcpTransport.connect(
                    "127.0.0.1",
                    port,
                    tls=tls_section,
                    auth_token="secret" if auth else None,
                )
                break
            except OSError as error:
                last_error = error
                time.sleep(0.1)
        else:
            raise TimeoutError(f"worker listener did not start: {last_error}")

        try:
            exercise(transport, fixture)
        finally:
            envelope = rpc.new_envelope()
            envelope.init("shutdown")
            send(transport, envelope)
            transport.close()

        process.wait(timeout=30)
    finally:
        if process.poll() is None:
            process.kill()


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="batchwright-transport-smoke-") as directory:
        fixture = build_fixture_model(Path(directory) / "model")

        base = Path(directory)

        stdio_case(base / "stdio", fixture)
        tcp_case(base / "tcp", fixture, tls=False, auth=True)
        tcp_case(base / "tls", fixture, tls=True, auth=True)


if __name__ == "__main__":
    main()
