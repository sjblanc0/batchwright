"""Cached serial and per-model batched generation over one loaded model."""

from __future__ import annotations

from collections.abc import Callable

from batchwright_worker.cache import SequenceEvent, SequenceState
from batchwright_worker.detokenizer import BufferedDetokenizer
from batchwright_worker.hf import (
    LoadedHFModel,
    decode_forward,
    load_hf_model,
    prefill_forward,
)
from batchwright_worker.runtime import (
    GenerationError,
    GenerationRequest,
    GenerationResult,
    ModelConfig,
    ModelMetadata,
    TokenDelta,
)
from batchwright_worker.sampling import make_generator, sample_token


class BatchedModel:
    """Explicit per-sequence caches owned by one worker process."""

    def __init__(self, loaded: LoadedHFModel) -> None:
        self.loaded = loaded
        self._sequences: dict[int, SequenceState] = {}

    def reset(self) -> None:
        self._sequences.clear()

    def active_sequence_ids(self) -> list[int]:
        return sorted(self._sequences)

    def _sample(self, logits, sequence: SequenceState) -> tuple[int, str]:
        try:
            token_id = sample_token(
                logits,
                sequence.temperature,
                sequence.top_p,
                generator=sequence.generator,
            )
        except ValueError as exc:
            raise GenerationError("invalid_logits", str(exc)) from exc
        text = sequence.detokenizer.push(token_id)
        return token_id, text

    def _terminal_events(self, sequence: SequenceState, finish_reason: str) -> list[SequenceEvent]:
        events: list[SequenceEvent] = []
        tail = sequence.detokenizer.flush()
        if tail:
            events.append(SequenceEvent.token(sequence.sequence_id, sequence.request_id, -1, tail))

        events.append(
            SequenceEvent.finished(
                sequence.sequence_id,
                sequence.request_id,
                finish_reason,
                sequence.prompt_tokens,
                sequence.completion_tokens,
            )
        )

        sequence.finished = True
        self._sequences.pop(sequence.sequence_id, None)

        return events

    def _is_terminal(self, sequence: SequenceState, token_id: int) -> str | None:
        if self.loaded.eos_token_id is not None and token_id == self.loaded.eos_token_id:
            return "stop"

        if sequence.completion_tokens >= sequence.max_tokens:
            return "length"

        if sequence.prompt_tokens + sequence.completion_tokens >= self.loaded.max_model_len:
            return "length"

        return None

    def prefill(self, request: GenerationRequest) -> list[SequenceEvent]:
        if request.max_tokens <= 0:
            raise GenerationError("invalid_max_tokens", "max_tokens must be positive")

        if request.sequence_id in self._sequences:
            raise GenerationError("invalid_sequence", "sequence ID is already active")

        prompt_ids = self.loaded.tokenizer.encode(request.prompt)
        if not prompt_ids:
            raise GenerationError("empty_prompt", "prompt encoded to zero tokens")

        if len(prompt_ids) >= self.loaded.max_model_len:
            raise GenerationError(
                "context_length_exceeded",
                f"prompt has {len(prompt_ids)} tokens but context limit is "
                f"{self.loaded.max_model_len}",
            )

        logits, cache = prefill_forward(self.loaded, prompt_ids)

        detokenizer = BufferedDetokenizer(self.loaded.tokenizer)
        generator = make_generator(self.loaded.device, request.seed)
        sequence = SequenceState(
            sequence_id=request.sequence_id,
            request_id=request.request_id,
            prompt_ids=list(prompt_ids),
            generated_ids=[],
            cache=cache,
            last_token=0,
            prompt_tokens=len(prompt_ids),
            completion_tokens=0,
            max_tokens=request.max_tokens,
            temperature=request.temperature,
            top_p=request.top_p,
            generator=generator,
            detokenizer=detokenizer,
        )

        token_id, text = self._sample(logits, sequence)
        sequence.generated_ids.append(token_id)
        sequence.last_token = token_id
        sequence.completion_tokens += 1

        events = [SequenceEvent.token(request.sequence_id, request.request_id, token_id, text)]
        reason = self._is_terminal(sequence, token_id)
        if reason is not None:
            events.extend(self._terminal_events(sequence, reason))
        else:
            self._sequences[request.sequence_id] = sequence

        return events

    def decode(self, sequence_ids: list[int]) -> list[SequenceEvent]:
        if not sequence_ids:
            raise GenerationError("invalid_sequence", "decode requires sequence IDs")
        if len(set(sequence_ids)) != len(sequence_ids):
            raise GenerationError("invalid_sequence", "decode sequence IDs are duplicated")

        sequences: list[SequenceState] = []
        for sequence_id in sequence_ids:
            sequence = self._sequences.get(sequence_id)
            if sequence is None:
                raise GenerationError(
                    "invalid_sequence",
                    f"sequence {sequence_id} is unknown or not prefilled",
                )
            sequences.append(sequence)

        caches = [sequence.cache for sequence in sequences]
        last_tokens = [sequence.last_token for sequence in sequences]
        positions = [sequence.cache_len for sequence in sequences]

        logits, updated_caches = decode_forward(self.loaded, caches, last_tokens, positions)

        input_index = {sequence.sequence_id: index for index, sequence in enumerate(sequences)}
        ordered = sorted(sequences, key=lambda sequence: sequence.request_id)
        event_groups: list[tuple[int, list[SequenceEvent]]] = []

        for sequence in ordered:
            index = input_index[sequence.sequence_id]
            token_id, text = self._sample(logits[index], sequence)
            sequence.cache = updated_caches[index]
            sequence.generated_ids.append(token_id)
            sequence.last_token = token_id
            sequence.completion_tokens += 1

            events = [
                SequenceEvent.token(sequence.sequence_id, sequence.request_id, token_id, text)
            ]
            reason = self._is_terminal(sequence, token_id)
            if reason is not None:
                events.extend(self._terminal_events(sequence, reason))
            event_groups.append((sequence.request_id, events))

        event_groups.sort(key=lambda group: group[0])

        return [event for _, events in event_groups for event in events]

    def cancel(self, sequence_id: int) -> list[SequenceEvent]:
        sequence = self._sequences.pop(sequence_id, None)
        if sequence is None:
            return [SequenceEvent.cancelled(sequence_id, sequence_id, 0, 0)]
        sequence.finished = True
        return [
            SequenceEvent.cancelled(
                sequence.sequence_id,
                sequence.request_id,
                sequence.prompt_tokens,
                sequence.completion_tokens,
            )
        ]


class CachedRuntime:
    """One-model worker runtime with cached serial and batched generation."""

    def __init__(self) -> None:
        self._loaded: LoadedHFModel | None = None
        self._metadata: ModelMetadata | None = None
        self._batched: BatchedModel | None = None

    def metadata(self) -> ModelMetadata:
        if self._metadata is None:
            raise GenerationError("not_ready", "model is not loaded")
        return self._metadata

    def ready(self) -> bool:
        return self._loaded is not None

    def load(self, config: ModelConfig) -> None:
        if self._loaded is not None:
            raise GenerationError("already_loaded", "model is already loaded")
        loaded = load_hf_model(config)
        self._loaded = loaded
        self._metadata = loaded.metadata
        self._batched = BatchedModel(loaded)

    def generate(
        self,
        request: GenerationRequest,
        cancel_check: Callable[[], bool],
        emit: Callable[[TokenDelta], None],
    ) -> GenerationResult:
        if self._loaded is None or self._batched is None:
            raise GenerationError("not_ready", "model is not loaded")

        if request.model_id != self._metadata.model_id:
            raise GenerationError("model_mismatch", "request model ID does not match")

        sequence_id = request.sequence_id
        prompt_tokens = 0
        completion_tokens = 0
        text_parts: list[str] = []
        finish_reason = "length"

        try:

            def handle(events: list[SequenceEvent]) -> tuple[bool, int]:
                nonlocal prompt_tokens, completion_tokens, finish_reason
                terminal = False

                for event in events:
                    if event.kind == "token":
                        emit(TokenDelta(token_id=event.token_id, text=event.text))
                        text_parts.append(event.text)
                    elif event.kind == "finished":
                        prompt_tokens = event.prompt_tokens
                        completion_tokens = event.completion_tokens
                        finish_reason = event.finish_reason
                        terminal = True
                    elif event.kind == "cancelled":
                        prompt_tokens = event.prompt_tokens
                        completion_tokens = event.completion_tokens
                        finish_reason = "cancelled"
                        terminal = True
                    elif event.kind == "error":
                        raise GenerationError(event.code, event.message)
                return terminal, event.sequence_id

            terminal, _ = handle(self._batched.prefill(request))
            if terminal:
                return GenerationResult(
                    finish_reason=finish_reason,
                    prompt_tokens=prompt_tokens,
                    completion_tokens=completion_tokens,
                    text="".join(text_parts),
                )

            while True:
                if cancel_check():
                    handle(self._batched.cancel(sequence_id))
                    break
                events = self._batched.decode([sequence_id])
                terminal, _ = handle(events)
                if terminal:
                    break

            return GenerationResult(
                finish_reason=finish_reason,
                prompt_tokens=prompt_tokens,
                completion_tokens=completion_tokens,
                text="".join(text_parts),
            )
        except GenerationError:
            self._batched.cancel(sequence_id)
            raise
        except Exception as exc:  # noqa: BLE001 - request-local failure
            self._batched.cancel(sequence_id)
            raise GenerationError("internal_error", str(exc)) from exc

    def prefill(self, request: GenerationRequest) -> list[SequenceEvent]:
        if self._batched is None:
            raise GenerationError("not_ready", "model is not loaded")

        if request.model_id != self._metadata.model_id:
            raise GenerationError("model_mismatch", "request model ID does not match")

        return self._batched.prefill(request)

    def decode(self, sequence_ids: list[int]) -> list[SequenceEvent]:
        if self._batched is None:
            raise GenerationError("not_ready", "model is not loaded")
        return self._batched.decode(sequence_ids)

    def cancel_sequence(self, sequence_id: int) -> list[SequenceEvent]:
        if self._batched is None:
            return []
        return self._batched.cancel(sequence_id)

    def reset(self) -> None:
        """Drop all per-request KV sequences while keeping model weights warm."""
        if self._batched is not None:
            self._batched.reset()

    def close(self) -> None:
        if self._batched is not None:
            self._batched.reset()
        self._loaded = None
        self._metadata = None
        self._batched = None


__all__ = ["BatchedModel", "CachedRuntime"]
