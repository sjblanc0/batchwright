from __future__ import annotations

import os
import select
import threading
import time
from typing import Any, BinaryIO

from batchwright_worker import rpc
from batchwright_worker.runtime import (
    GenerationError,
    GenerationRequest,
    GenerationResult,
    ModelConfig,
    ModelMetadata,
    TokenDelta,
)
from batchwright_worker.server import WorkerServer

MODEL_ID = "fixture-model"
READ_TIMEOUT = 5.0


class BlockingRuntime:
    def __init__(self) -> None:
        self.metadata_value = ModelMetadata(
            model_id=MODEL_ID,
            device="cpu",
            dtype="float32",
            max_model_len=64,
            vocab_size=256,
            eos_token_id=None,
        )
        self.loaded = False
        self.closed = False

    def metadata(self) -> ModelMetadata:
        return self.metadata_value

    def ready(self) -> bool:
        return self.loaded

    def load(self, config: ModelConfig) -> None:
        assert config.model_id == MODEL_ID
        self.loaded = True

    def generate(
        self,
        request: GenerationRequest,
        cancel_check,
        emit,
    ) -> GenerationResult:
        emit(TokenDelta(token_id=1, text="x"))

        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            if cancel_check():
                return GenerationResult(
                    finish_reason="cancelled",
                    prompt_tokens=1,
                    completion_tokens=1,
                    text="x",
                )
            time.sleep(0.005)

        return GenerationResult(
            finish_reason="length",
            prompt_tokens=1,
            completion_tokens=1,
            text="x",
        )

    def close(self) -> None:
        self.closed = True


def send(stream: BinaryIO, envelope: Any) -> None:
    rpc.write_envelope(stream, envelope)


def read_message(stream: BinaryIO) -> Any:
    readable, _, _ = select.select([stream], [], [], READ_TIMEOUT)
    if not readable:
        raise TimeoutError("timed out waiting for worker output")
    with rpc.read_envelope(stream) as envelope:
        kind = envelope.which()
        payload: dict[str, Any] = {
            "kind": kind,
            "request_id": int(envelope.requestId),
            "sequence_id": int(envelope.sequenceId),
            "event_seq": int(envelope.eventSeq),
            "model_id": str(envelope.modelId),
        }

        if kind == "ready":
            payload.update(
                {
                    "ready_model_id": str(envelope.ready.modelId),
                    "max_model_len": int(envelope.ready.maxModelLen),
                }
            )
        elif kind == "token":
            payload.update(
                {
                    "token_id": int(envelope.token.tokenId),
                    "text": str(envelope.token.text),
                }
            )
        elif kind == "cancelled":
            payload.update(
                {
                    "completion_tokens": int(envelope.cancelled.completionTokens),
                    "prompt_tokens": int(envelope.cancelled.promptTokens),
                }
            )
        elif kind == "error":
            payload.update(
                {
                    "code": str(envelope.error.code),
                    "fatal": bool(envelope.error.fatal),
                }
            )

        return payload


def hello_envelope() -> Any:
    envelope = rpc.new_envelope(model_id=MODEL_ID)

    hello = envelope.init("hello")
    hello.modelPath = "/tmp/model"
    hello.modelId = MODEL_ID
    hello.device = "cpu"
    hello.dtype = "float32"
    hello.maxModelLen = 64

    return envelope


def generate_envelope(request_id: int, model_id: str = MODEL_ID) -> Any:
    envelope = rpc.new_envelope(
        request_id=request_id,
        sequence_id=request_id,
        model_id=model_id,
    )

    generate = envelope.init("generate")
    generate.prompt = "x"
    generate.maxTokens = 16
    generate.temperature = 0.0
    generate.topP = 1.0
    generate.hasSeed = False

    return envelope


def cancel_envelope(request_id: int) -> Any:
    envelope = rpc.new_envelope(request_id=request_id, sequence_id=request_id)

    cancel = envelope.init("cancel")
    cancel.sequenceId = request_id

    return envelope


def shutdown_envelope() -> Any:
    envelope = rpc.new_envelope()
    envelope.init("shutdown")

    return envelope


class FailingRuntime(BlockingRuntime):
    def load(self, config: ModelConfig) -> None:
        raise GenerationError("model_load_failed", "fixture load failed")


def test_model_load_failure_is_fatal_and_exits_nonzero() -> None:
    input_read_fd, input_write_fd = os.pipe()
    output_read_fd, output_write_fd = os.pipe()

    input_stream = os.fdopen(input_read_fd, "rb", buffering=0)
    output_stream = os.fdopen(output_write_fd, "wb", buffering=0)
    writer = os.fdopen(input_write_fd, "wb", buffering=0)
    reader = os.fdopen(output_read_fd, "rb", buffering=0)

    server = WorkerServer(
        input_stream,
        output_stream,
        runtime_factory=FailingRuntime,
    )

    exit_codes: list[int] = []
    thread = threading.Thread(target=lambda: exit_codes.append(server.run()), daemon=True)

    thread.start()

    try:
        send(writer, hello_envelope())
        error = read_message(reader)
        assert error["kind"] == "error"
        assert error["code"] == "model_load_failed"
        assert error["fatal"] is True

        thread.join(timeout=5)
        assert not thread.is_alive()
        assert exit_codes == [1]
    finally:
        writer.close()
        reader.close()
        input_stream.close()
        output_stream.close()
        thread.join(timeout=5)


def test_server_rejects_mismatch_and_emits_one_terminal_event() -> None:
    input_read_fd, input_write_fd = os.pipe()
    output_read_fd, output_write_fd = os.pipe()

    input_stream = os.fdopen(input_read_fd, "rb", buffering=0)
    output_stream = os.fdopen(output_write_fd, "wb", buffering=0)
    writer = os.fdopen(input_write_fd, "wb", buffering=0)
    reader = os.fdopen(output_read_fd, "rb", buffering=0)

    runtime = BlockingRuntime()
    server = WorkerServer(
        input_stream,
        output_stream,
        runtime_factory=lambda: runtime,
    )

    thread = threading.Thread(target=server.run, daemon=True)

    thread.start()

    try:
        send(writer, hello_envelope())
        ready = read_message(reader)
        assert ready["kind"] == "ready"
        assert ready["ready_model_id"] == MODEL_ID

        send(writer, generate_envelope(2, model_id="wrong-model"))
        mismatch = read_message(reader)
        assert mismatch["kind"] == "error"
        assert mismatch["code"] == "model_mismatch"
        assert mismatch["fatal"] is False

        send(writer, generate_envelope(1))
        token = read_message(reader)
        assert token["kind"] == "token"
        assert token["event_seq"] == 1

        send(writer, cancel_envelope(1))
        send(writer, cancel_envelope(1))
        cancelled = read_message(reader)
        assert cancelled["kind"] == "cancelled"
        assert cancelled["event_seq"] == 2
        assert cancelled["completion_tokens"] == 1

        send(writer, shutdown_envelope())
        bye = read_message(reader)
        assert bye["kind"] == "bye"

        thread.join(timeout=5)
        assert not thread.is_alive()
        assert runtime.closed is True
    finally:
        writer.close()
        reader.close()
        input_stream.close()
        output_stream.close()
        thread.join(timeout=5)
