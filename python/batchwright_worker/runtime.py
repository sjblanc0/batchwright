"""Typed runtime contracts and the reference HF runtime."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Protocol


@dataclass(frozen=True)
class ModelConfig:
    model_path: str
    model_id: str
    device: str
    dtype: str
    max_model_len: int


@dataclass(frozen=True)
class ModelMetadata:
    model_id: str
    device: str
    dtype: str
    max_model_len: int
    vocab_size: int
    eos_token_id: int | None


@dataclass(frozen=True)
class GenerationRequest:
    request_id: int
    sequence_id: int
    model_id: str
    prompt: str
    max_tokens: int
    temperature: float
    top_p: float
    seed: int | None


@dataclass(frozen=True)
class TokenDelta:
    token_id: int
    text: str


@dataclass(frozen=True)
class GenerationResult:
    finish_reason: str
    prompt_tokens: int
    completion_tokens: int
    text: str


class GenerationError(Exception):
    """A request-local generation failure with a stable code."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code
        self.message = message


class Runtime(Protocol):
    def metadata(self) -> ModelMetadata: ...

    def ready(self) -> bool: ...

    def load(self, config: ModelConfig) -> None: ...

    def generate(
        self,
        request: GenerationRequest,
        cancel_check: Callable[[], bool],
        emit: Callable[[TokenDelta], None],
    ) -> GenerationResult: ...

    def close(self) -> None: ...


class ReferenceRuntime:
    """One-model runtime backed by the full-recompute reference generator."""

    def __init__(self) -> None:
        self._loaded = None
        self._metadata: ModelMetadata | None = None

    def metadata(self) -> ModelMetadata:
        if self._metadata is None:
            raise GenerationError("not_ready", "model is not loaded")
        return self._metadata

    def ready(self) -> bool:
        return self._loaded is not None

    def load(self, config: ModelConfig) -> None:
        from batchwright_worker.hf import load_hf_model

        if self._loaded is not None:
            raise GenerationError("already_loaded", "model is already loaded")
        loaded = load_hf_model(config)
        self._loaded = loaded
        self._metadata = loaded.metadata

    def generate(
        self,
        request: GenerationRequest,
        cancel_check: Callable[[], bool],
        emit: Callable[[TokenDelta], None],
    ) -> GenerationResult:
        from batchwright_worker.reference import generate_reference

        if self._loaded is None:
            raise GenerationError("not_ready", "model is not loaded")

        if request.model_id != self._metadata.model_id:
            raise GenerationError("model_mismatch", "request model ID does not match")

        return generate_reference(
            self._loaded,
            request,
            cancel_check=cancel_check,
            emit=emit,
        )

    def close(self) -> None:
        self._loaded = None
        self._metadata = None


__all__ = [
    "GenerationError",
    "GenerationRequest",
    "GenerationResult",
    "ModelConfig",
    "ModelMetadata",
    "ReferenceRuntime",
    "Runtime",
    "TokenDelta",
]
