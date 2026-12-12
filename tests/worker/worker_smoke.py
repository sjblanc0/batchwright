#!/usr/bin/env python3
"""Start the real worker with a generated fixture and exercise the RPC surface."""

from __future__ import annotations

import argparse
import select
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "python" / "tests"))

from batchwright_worker import rpc  # noqa: E402
from fixtures import build_fixture_model  # noqa: E402

READ_TIMEOUT_SECONDS = 120.0


@dataclass(frozen=True)
class Event:
    kind: str
    request_id: int
    sequence_id: int
    event_seq: int
    model_id: str
    token_id: int | None = None
    text: str = ""
    finish_reason: str = ""
    prompt_tokens: int = 0
    completion_tokens: int = 0
    code: str = ""
    message: str = ""
    fatal: bool = False
    ready_model_id: str = ""
    device: str = ""
    dtype: str = ""
    max_model_len: int = 0
    vocab_size: int = 0
    has_eos: bool = False


def _event_from_reader(envelope) -> Event:
    kind = envelope.which()
    common = {
        "kind": kind,
        "request_id": int(envelope.requestId),
        "sequence_id": int(envelope.sequenceId),
        "event_seq": int(envelope.eventSeq),
        "model_id": str(envelope.modelId),
    }

    if kind == "ready":
        payload = envelope.ready
        return Event(
            **common,
            ready_model_id=str(payload.modelId),
            device=str(payload.device),
            dtype=str(payload.dtype),
            max_model_len=int(payload.maxModelLen),
            vocab_size=int(payload.vocabSize),
            has_eos=bool(payload.hasEos),
        )

    if kind == "token":
        payload = envelope.token
        return Event(**common, token_id=int(payload.tokenId), text=str(payload.text))

    if kind == "finished":
        payload = envelope.finished
        return Event(
            **common,
            finish_reason=str(payload.finishReason),
            prompt_tokens=int(payload.promptTokens),
            completion_tokens=int(payload.completionTokens),
        )

    if kind == "cancelled":
        payload = envelope.cancelled
        return Event(
            **common,
            finish_reason="cancelled",
            prompt_tokens=int(payload.promptTokens),
            completion_tokens=int(payload.completionTokens),
        )

    if kind == "error":
        payload = envelope.error
        return Event(
            **common,
            code=str(payload.code),
            message=str(payload.message),
            fatal=bool(payload.fatal),
        )

    return Event(**common)


def read_event(process: subprocess.Popen[bytes], timeout: float = READ_TIMEOUT_SECONDS) -> Event:
    if process.stdout is None:
        raise RuntimeError("worker stdout is unavailable")
    readable, _, _ = select.select([process.stdout], [], [], timeout)

    if not readable:
        raise TimeoutError("timed out waiting for worker event")
    with rpc.read_envelope(process.stdout) as envelope:
        return _event_from_reader(envelope)


def send(process: subprocess.Popen[bytes], envelope) -> None:
    if process.stdin is None:
        raise RuntimeError("worker stdin is unavailable")

    rpc.write_envelope(process.stdin, envelope)


def send_hello(process: subprocess.Popen[bytes], fixture) -> None:
    envelope = rpc.new_envelope(model_id=fixture.model_id)
    hello = envelope.init("hello")
    hello.modelPath = str(fixture.path)
    hello.modelId = fixture.model_id
    hello.device = "cpu"
    hello.dtype = "float32"
    hello.maxModelLen = fixture.max_model_len

    send(process, envelope)


def send_generate(
    process: subprocess.Popen[bytes],
    *,
    fixture,
    request_id: int,
    sequence_id: int,
    prompt: str,
    max_tokens: int,
    model_id: str | None = None,
) -> None:
    envelope = rpc.new_envelope(
        request_id=request_id,
        sequence_id=sequence_id,
        model_id=model_id or fixture.model_id,
    )
    generate = envelope.init("generate")
    generate.prompt = prompt
    generate.maxTokens = max_tokens
    generate.temperature = 0.0
    generate.topP = 1.0
    generate.hasSeed = False

    send(process, envelope)


def send_cancel(process: subprocess.Popen[bytes], *, request_id: int, sequence_id: int) -> None:
    envelope = rpc.new_envelope(request_id=request_id, sequence_id=sequence_id)
    cancel = envelope.init("cancel")
    cancel.sequenceId = sequence_id

    send(process, envelope)


def send_shutdown(process: subprocess.Popen[bytes]) -> None:
    envelope = rpc.new_envelope()
    envelope.init("shutdown")

    send(process, envelope)


def read_terminal(
    process: subprocess.Popen[bytes],
    *,
    request_id: int,
) -> tuple[list[Event], Event]:
    events: list[Event] = []

    while True:
        event = read_event(process)
        if event.request_id != request_id:
            raise AssertionError(
                f"received event for request {event.request_id}, expected {request_id}"
            )
        events.append(event)

        if event.kind in {"finished", "cancelled", "error"}:
            expected_sequences = list(range(1, len(events) + 1))
            actual_sequences = [item.event_seq for item in events]
            if actual_sequences != expected_sequences:
                raise AssertionError(
                    "event sequence mismatch: "
                    f"expected {expected_sequences}, got {actual_sequences}"
                )

            terminals = [item for item in events if item.kind in {"finished", "cancelled", "error"}]
            if len(terminals) != 1:
                raise AssertionError("expected exactly one terminal event")
            if event.request_id != request_id or event.event_seq != len(events):
                raise AssertionError("terminal event sequence is inconsistent")

            return events, event


def run(worker_bin: str | None = None) -> None:
    with tempfile.TemporaryDirectory(prefix="batchwright-worker-smoke-") as directory:
        fixture = build_fixture_model(directory)

        worker_config = Path(directory) / "worker.yaml"
        worker_config.write_text(
            "\n".join(
                [
                    "model:",
                    f"  id: {fixture.model_id}",
                    f"  path: {fixture.path}",
                    "  device: cpu",
                    "  dtype: float32",
                    f"  max_model_len: {fixture.max_model_len}",
                    "transport:",
                    "  kind: stdio",
                ]
            )
        )

        worker_command = (
            [worker_bin, "serve", "--config", str(worker_config)]
            if worker_bin is not None
            else [
                sys.executable,
                "-m",
                "batchwright_worker",
                "serve",
                "--config",
                str(worker_config),
            ]
        )

        process = subprocess.Popen(
            worker_command,
            cwd=ROOT,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )

        try:
            send_hello(process, fixture)
            ready = read_event(process)
            if ready.kind != "ready":
                raise AssertionError(f"expected ready, got {ready.kind}")
            if ready.ready_model_id != fixture.model_id:
                raise AssertionError("ready model ID mismatch")
            if ready.max_model_len != fixture.max_model_len:
                raise AssertionError("ready context limit mismatch")
            if ready.vocab_size <= 0:
                raise AssertionError("ready vocab size is invalid")

            send_generate(
                process,
                fixture=fixture,
                request_id=1,
                sequence_id=1,
                prompt="Hello",
                max_tokens=4,
            )
            greedy_events, greedy_terminal = read_terminal(process, request_id=1)
            if greedy_terminal.kind != "finished":
                raise AssertionError(f"expected finished, got {greedy_terminal.kind}")
            token_events = [event for event in greedy_events if event.kind == "token"]
            if not token_events:
                raise AssertionError("greedy generation produced no token events")
            if greedy_terminal.completion_tokens < 1:
                raise AssertionError("greedy generation reported no completion tokens")
            if any(event.model_id != fixture.model_id for event in greedy_events):
                raise AssertionError("greedy events carried the wrong model ID")

            send_generate(
                process,
                fixture=fixture,
                request_id=2,
                sequence_id=2,
                prompt="Hello",
                max_tokens=2,
                model_id="wrong-model",
            )
            mismatch = read_event(process)
            if mismatch.kind != "error" or mismatch.code != "model_mismatch":
                raise AssertionError(
                    f"expected model_mismatch, got {mismatch.kind}/{mismatch.code}"
                )

            if mismatch.fatal:
                raise AssertionError("model mismatch should not be fatal")

            send_generate(
                process,
                fixture=fixture,
                request_id=3,
                sequence_id=3,
                prompt="The quick brown fox jumps over the lazy dog",
                max_tokens=250,
            )
            send_cancel(process, request_id=3, sequence_id=3)
            send_cancel(process, request_id=3, sequence_id=3)
            cancel_events, cancel_terminal = read_terminal(process, request_id=3)
            if cancel_terminal.kind != "cancelled":
                raise AssertionError(
                    "expected cancelled, got "
                    f"{cancel_terminal.kind} after {len(cancel_events)} events"
                )

            send_shutdown(process)
            bye = read_event(process)
            if bye.kind != "bye":
                raise AssertionError(f"expected bye, got {bye.kind}")

            if process.wait(timeout=30) != 0:
                raise AssertionError("worker exited nonzero")
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)

            stderr = b""
            if process.stderr is not None:
                stderr = process.stderr.read()
            if process.returncode != 0 and stderr:
                sys.stderr.buffer.write(stderr)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--worker-bin", help="Bazel-built worker executable")

    args = parser.parse_args(argv)

    run(args.worker_bin)

    print("worker-smoke: ok")


if __name__ == "__main__":
    main()
