"""Single-model worker process speaking framed Cap'n Proto over stdio."""

from __future__ import annotations

import logging
import threading
from dataclasses import dataclass, field
from typing import Any, BinaryIO

from batchwright_worker.batched import CachedRuntime
from batchwright_worker.config import WorkerConfig
from batchwright_worker.rpc import (
    DEFAULT_MAX_FRAME_BYTES,
    ConnectionClosed,
    ModelMismatch,
    RpcError,
    UnsupportedVersion,
    new_envelope,
    read_envelope_payload,
)
from batchwright_worker.runtime import (
    GenerationError,
    GenerationRequest,
    ModelConfig,
    Runtime,
    TokenDelta,
)
from batchwright_worker.transport import FrameTransport, StreamTransport

logger = logging.getLogger(__name__)

GENERATION_JOIN_TIMEOUT_SECONDS = 10.0


@dataclass
class _ActiveRequest:
    request: GenerationRequest
    cancel_event: threading.Event = field(default_factory=threading.Event)
    next_event_seq: int = 1
    terminal: bool = False


class WorkerServer:
    """Serve exactly one loaded model over a binary input/output pair."""

    def __init__(
        self,
        input_stream: BinaryIO | None,
        output_stream: BinaryIO | None,
        *,
        runtime_factory: Any = CachedRuntime,
        max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES,
        config: WorkerConfig | None = None,
        transport: FrameTransport | None = None,
    ) -> None:
        if transport is None:
            if input_stream is None or output_stream is None:
                raise ValueError("WorkerServer requires streams or a transport")
            transport = StreamTransport(input_stream, output_stream)
        self._transport = transport
        self._config = config
        self._max_frame_bytes = max_frame_bytes
        self._runtime: Runtime = runtime_factory()
        self._model_id: str | None = None
        self._active: _ActiveRequest | None = None
        self._state_lock = threading.Lock()
        self._write_lock = threading.Lock()
        self._generation_thread: threading.Thread | None = None
        self._stop_requested = False
        self._fatal_error = False
        self._io_failed = False

    def run(self) -> int:
        exit_code = 0
        try:
            while not self._stop_requested:
                try:
                    payload = self._transport.read_frame(self._max_frame_bytes)
                    with read_envelope_payload(payload) as envelope:
                        keep_running = self._handle_envelope(envelope)
                except ConnectionClosed:
                    break
                except (UnsupportedVersion, ModelMismatch) as exc:
                    self._safe_fatal_error("protocol_error", str(exc))
                    exit_code = 1
                    break
                except RpcError as exc:
                    self._safe_fatal_error("protocol_error", str(exc))
                    exit_code = 1
                    break

                if not keep_running:
                    break
        finally:
            self._cancel_active()
            self._join_generation()
            self._runtime.close()

        if self._io_failed or self._fatal_error:
            exit_code = 1
        return exit_code

    def _handle_envelope(self, envelope: Any) -> bool:
        message_type = envelope.which()

        if message_type == "hello":
            return self._handle_hello(envelope)
        if message_type == "generate":
            return self._handle_generate(envelope)
        if message_type == "prefill":
            return self._handle_prefill(envelope)
        if message_type == "decode":
            return self._handle_decode(envelope)
        if message_type == "cancel":
            self._handle_cancel(envelope)
            return True

        if message_type == "shutdown":
            self._handle_shutdown()
            return False

        self._safe_fatal_error(
            "protocol_error",
            f"unexpected worker-bound message: {message_type}",
            request_id=int(envelope.requestId),
            sequence_id=int(envelope.sequenceId),
        )
        return False

    def _handle_hello(self, envelope: Any) -> bool:
        if self._model_id is not None:
            self._safe_fatal_error("protocol_error", "hello was already completed")
            return False
        hello = envelope.hello
        hello_model_id = str(hello.modelId)

        if self._config is not None:
            model_id = self._config.model.model_id
            model_path = self._config.model.path
            device = self._config.model.device
            dtype = self._config.model.dtype
            max_model_len = self._config.model.max_model_len

            if hello_model_id != model_id or str(envelope.modelId) != model_id:
                self._safe_fatal_error(
                    "model_mismatch",
                    "hello model ID does not match worker configuration",
                )
                return False
        else:
            model_path = str(hello.modelPath)
            model_id = hello_model_id
            device = str(hello.device)
            dtype = str(hello.dtype)
            max_model_len = int(hello.maxModelLen)

            if not model_path or not model_id or not device or not dtype or max_model_len <= 0:
                self._safe_fatal_error("invalid_hello", "hello contains missing or invalid fields")
                return False

            if str(envelope.modelId) != model_id:
                self._safe_fatal_error("model_mismatch", "envelope and hello model IDs differ")
                return False

        config = ModelConfig(
            model_path=model_path,
            model_id=model_id,
            device=device,
            dtype=dtype,
            max_model_len=max_model_len,
        )

        try:
            self._runtime.load(config)
        except GenerationError as exc:
            self._safe_fatal_error(exc.code, exc.message)
            return False
        except Exception as exc:  # noqa: BLE001 - worker load failure is fatal
            self._safe_fatal_error("model_load_failed", str(exc))
            return False

        metadata = self._runtime.metadata()

        self._model_id = model_id

        ready = new_envelope(model_id=model_id)
        payload = ready.init("ready")
        payload.modelId = metadata.model_id
        payload.device = metadata.device
        payload.dtype = metadata.dtype
        payload.maxModelLen = metadata.max_model_len
        payload.vocabSize = metadata.vocab_size
        payload.hasEos = metadata.eos_token_id is not None
        payload.eosTokenId = metadata.eos_token_id if metadata.eos_token_id is not None else -1

        try:
            self._send(ready)
        except RpcError:
            return False

        logger.info("worker ready for model %s", metadata.model_id)
        return True

    def _handle_generate(self, envelope: Any) -> bool:
        if self._model_id is None:
            self._safe_fatal_error("hello_required", "generate arrived before hello")
            return False

        if str(envelope.modelId) != self._model_id:
            self._send_error(
                request_id=int(envelope.requestId),
                sequence_id=int(envelope.sequenceId),
                event_seq=1,
                code="model_mismatch",
                message="request model ID does not match the loaded model",
                fatal=False,
            )
            return True

        request = envelope.generate
        seed = int(request.seed) if request.hasSeed else None
        generation_request = GenerationRequest(
            request_id=int(envelope.requestId),
            sequence_id=int(envelope.sequenceId),
            model_id=str(envelope.modelId),
            prompt=str(request.prompt),
            max_tokens=int(request.maxTokens),
            temperature=float(request.temperature),
            top_p=float(request.topP),
            seed=seed,
        )

        with self._state_lock:
            if self._active is not None:
                busy = True
            else:
                active = _ActiveRequest(request=generation_request)
                self._active = active
                self._generation_thread = threading.Thread(
                    target=self._run_generation,
                    args=(active,),
                    name=f"generation-{generation_request.request_id}",
                    daemon=True,
                )
                busy = False

        if busy:
            self._send_error(
                request_id=generation_request.request_id,
                sequence_id=generation_request.sequence_id,
                event_seq=1,
                code="busy",
                message="another generation is active",
                fatal=False,
            )
            return True

        self._generation_thread.start()  # type: ignore[union-attr]
        return True

    def _handle_prefill(self, envelope: Any) -> bool:
        if self._model_id is None:
            self._safe_fatal_error("hello_required", "prefill arrived before hello")
            return False

        if str(envelope.modelId) != self._model_id:
            self._send_error(
                request_id=int(envelope.requestId),
                sequence_id=int(envelope.sequenceId),
                event_seq=1,
                code="model_mismatch",
                message="request model ID does not match the loaded model",
                fatal=False,
            )
            self._send_step_done(int(envelope.requestId))
            return True

        request = envelope.prefill
        generation_request = GenerationRequest(
            request_id=int(envelope.requestId),
            sequence_id=int(envelope.sequenceId),
            model_id=str(envelope.modelId),
            prompt=str(request.prompt),
            max_tokens=int(request.maxTokens),
            temperature=float(request.temperature),
            top_p=float(request.topP),
            seed=int(request.seed) if request.hasSeed else None,
        )

        with self._state_lock:
            serial_active = self._active is not None

        if serial_active:
            self._send_error(
                request_id=generation_request.request_id,
                sequence_id=generation_request.sequence_id,
                event_seq=1,
                code="busy",
                message="a serial generation is active",
                fatal=False,
            )
            self._send_step_done(generation_request.request_id)
            return True

        try:
            events = self._runtime.prefill(generation_request)
        except GenerationError as exc:
            self._send_error(
                request_id=generation_request.request_id,
                sequence_id=generation_request.sequence_id,
                event_seq=1,
                code=exc.code,
                message=exc.message,
                fatal=False,
            )
            self._send_step_done(generation_request.request_id)
            return True
        except Exception as exc:  # noqa: BLE001 - request-local prefill failure
            logger.exception("prefill failed for request %s", generation_request.request_id)
            self._send_error(
                request_id=generation_request.request_id,
                sequence_id=generation_request.sequence_id,
                event_seq=1,
                code="internal_error",
                message=str(exc),
                fatal=False,
            )
            self._send_step_done(generation_request.request_id)
            return True

        self._send_sequence_events(events)
        self._send_step_done(generation_request.request_id)
        return True

    def _handle_decode(self, envelope: Any) -> bool:
        command_id = int(envelope.requestId)

        if self._model_id is None:
            self._safe_fatal_error("hello_required", "decode arrived before hello")
            return False

        if str(envelope.modelId) != self._model_id:
            self._send_error(
                request_id=command_id,
                sequence_id=0,
                event_seq=1,
                code="model_mismatch",
                message="request model ID does not match the loaded model",
                fatal=False,
            )
            self._send_step_done(command_id)
            return True

        with self._state_lock:
            serial_active = self._active is not None

        if serial_active:
            self._send_error(
                request_id=command_id,
                sequence_id=0,
                event_seq=1,
                code="busy",
                message="a serial generation is active",
                fatal=False,
            )
            self._send_step_done(command_id)
            return True

        sequence_ids = [int(sequence_id) for sequence_id in envelope.decode.sequenceIds]

        try:
            events = self._runtime.decode(sequence_ids)
        except GenerationError as exc:
            self._send_error(
                request_id=command_id,
                sequence_id=0,
                event_seq=1,
                code=exc.code,
                message=exc.message,
                fatal=False,
            )
            self._send_step_done(command_id)
            return True
        except Exception as exc:  # noqa: BLE001 - request-local decode failure
            logger.exception("decode failed for command %s", command_id)
            self._send_error(
                request_id=command_id,
                sequence_id=0,
                event_seq=1,
                code="internal_error",
                message=str(exc),
                fatal=False,
            )
            self._send_step_done(command_id)
            return True

        self._send_sequence_events(events)
        self._send_step_done(command_id)
        return True

    def _send_step_done(self, request_id: int) -> None:
        envelope = new_envelope(
            request_id=request_id,
            sequence_id=0,
            event_seq=0,
            model_id=self._model_id or "",
        )
        envelope.init("stepDone")
        self._send(envelope)

    def _send_sequence_events(self, events: Any) -> None:
        event_seq = 1

        for event in events:
            envelope = new_envelope(
                request_id=event.request_id,
                sequence_id=event.sequence_id,
                event_seq=event_seq,
                model_id=self._model_id or "",
            )
            event_seq += 1

            if event.kind == "token":
                token = envelope.init("token")
                token.tokenId = event.token_id
                token.text = event.text
            elif event.kind == "finished":
                finished = envelope.init("finished")
                finished.finishReason = event.finish_reason
                finished.promptTokens = event.prompt_tokens
                finished.completionTokens = event.completion_tokens
            elif event.kind == "cancelled":
                cancelled = envelope.init("cancelled")
                cancelled.reason = event.finish_reason or "cancelled"
                cancelled.promptTokens = event.prompt_tokens
                cancelled.completionTokens = event.completion_tokens
            elif event.kind == "error":
                error = envelope.init("error")
                error.code = event.code
                error.message = event.message
                error.fatal = False
            else:
                raise RuntimeError(f"unknown sequence event: {event.kind}")

            self._send(envelope)

    def _handle_cancel(self, envelope: Any) -> None:
        target = int(envelope.cancel.sequenceId) or int(envelope.requestId)

        with self._state_lock:
            active = self._active

        if active is not None:
            if target in (active.request.request_id, active.request.sequence_id):
                active.cancel_event.set()
            return

        cancel_sequence = getattr(self._runtime, "cancel_sequence", None)
        if cancel_sequence is not None:
            events = cancel_sequence(target)
            if events:
                self._send_sequence_events(events)

    def _handle_shutdown(self) -> None:
        self._cancel_active()
        self._join_generation()

        bye = new_envelope(model_id=self._model_id or "")
        bye.init("bye")
        try:
            self._send(bye)
        except RpcError:
            pass

        self._runtime.close()
        self._stop_requested = True

    def _run_generation(self, active: _ActiveRequest) -> None:
        try:
            result = self._runtime.generate(
                active.request,
                active.cancel_event.is_set,
                lambda delta: self._emit_token(active, delta),
            )

            if result.finish_reason == "cancelled":
                self._send_cancelled(active, result)
            else:
                self._send_finished(active, result)
        except GenerationError as exc:
            self._send_terminal_error(active, exc.code, exc.message)
        except Exception as exc:  # noqa: BLE001 - keep the worker alive on request failure
            logger.exception("generation failed for request %s", active.request.request_id)
            self._send_terminal_error(active, "internal_error", str(exc))
        finally:
            with self._state_lock:
                if self._active is active:
                    self._active = None

    def _emit_token(self, active: _ActiveRequest, delta: TokenDelta) -> None:
        with self._state_lock:
            if active.terminal:
                return
            event_seq = active.next_event_seq
            active.next_event_seq += 1

        envelope = new_envelope(
            request_id=active.request.request_id,
            sequence_id=active.request.sequence_id,
            event_seq=event_seq,
            model_id=active.request.model_id,
        )
        token = envelope.init("token")
        token.tokenId = delta.token_id
        token.text = delta.text
        self._send(envelope)

    def _send_finished(self, active: _ActiveRequest, result: Any) -> None:
        with self._state_lock:
            if active.terminal:
                return
            active.terminal = True
            event_seq = active.next_event_seq
            active.next_event_seq += 1

        envelope = new_envelope(
            request_id=active.request.request_id,
            sequence_id=active.request.sequence_id,
            event_seq=event_seq,
            model_id=active.request.model_id,
        )
        finished = envelope.init("finished")
        finished.finishReason = result.finish_reason
        finished.promptTokens = result.prompt_tokens
        finished.completionTokens = result.completion_tokens
        self._send(envelope)

    def _send_cancelled(self, active: _ActiveRequest, result: Any) -> None:
        with self._state_lock:
            if active.terminal:
                return
            active.terminal = True
            event_seq = active.next_event_seq
            active.next_event_seq += 1

        envelope = new_envelope(
            request_id=active.request.request_id,
            sequence_id=active.request.sequence_id,
            event_seq=event_seq,
            model_id=active.request.model_id,
        )
        cancelled = envelope.init("cancelled")
        cancelled.reason = "cancelled"
        cancelled.promptTokens = result.prompt_tokens
        cancelled.completionTokens = result.completion_tokens
        self._send(envelope)

    def _send_terminal_error(self, active: _ActiveRequest, code: str, message: str) -> None:
        with self._state_lock:
            if active.terminal:
                return
            active.terminal = True
            event_seq = active.next_event_seq
            active.next_event_seq += 1

        self._send_error(
            request_id=active.request.request_id,
            sequence_id=active.request.sequence_id,
            event_seq=event_seq,
            code=code,
            message=message,
            fatal=False,
            model_id=active.request.model_id,
        )

    def _send_error(
        self,
        *,
        request_id: int,
        sequence_id: int,
        event_seq: int,
        code: str,
        message: str,
        fatal: bool,
        model_id: str | None = None,
    ) -> None:
        envelope = new_envelope(
            request_id=request_id,
            sequence_id=sequence_id,
            event_seq=event_seq,
            model_id=model_id if model_id is not None else (self._model_id or ""),
        )
        error = envelope.init("error")
        error.code = code
        error.message = message
        error.fatal = fatal

        try:
            self._send(envelope)
        except RpcError:
            if fatal:
                self._io_failed = True

    def _safe_fatal_error(
        self,
        code: str,
        message: str,
        *,
        request_id: int = 0,
        sequence_id: int = 0,
    ) -> None:
        self._send_error(
            request_id=request_id,
            sequence_id=sequence_id,
            event_seq=1,
            code=code,
            message=message,
            fatal=True,
        )

        self._fatal_error = True
        self._stop_requested = True

    def _send(self, envelope: Any) -> None:
        try:
            with self._write_lock:
                self._transport.write_frame(envelope.to_bytes(), self._max_frame_bytes)
        except RpcError:
            self._io_failed = True
            self._stop_requested = True
            raise

    def _cancel_active(self) -> None:
        with self._state_lock:
            active = self._active
            if active is not None:
                active.cancel_event.set()

    def _join_generation(self) -> None:
        thread = self._generation_thread
        if thread is not None and thread.is_alive():
            thread.join(timeout=GENERATION_JOIN_TIMEOUT_SECONDS)

        with self._state_lock:
            self._generation_thread = None


__all__ = ["WorkerServer"]
