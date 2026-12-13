"""In-process, request-scoped generation for AWS Lambda."""

from __future__ import annotations

import os
import threading
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from batchwright_worker.batched import CachedRuntime
from batchwright_worker.config import WorkerConfig, load_worker_config
from batchwright_worker.runtime import (
    GenerationError,
    GenerationRequest,
    ModelConfig,
    Runtime,
)

DEFAULT_CONFIG_PATH = "/var/task/worker.yaml"
SUPPORTED_VERSION = 1


class LambdaRequestError(ValueError):
    """A malformed or unsupported Lambda invocation."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


@dataclass(frozen=True)
class LambdaRuntimeResult:
    request_id: int
    model: str
    tokens: list[dict[str, Any]]
    text: str
    finish_reason: str
    prompt_tokens: int
    completion_tokens: int

    def as_dict(self) -> dict[str, Any]:
        return {
            "version": SUPPORTED_VERSION,
            "request_id": self.request_id,
            "model": self.model,
            "tokens": self.tokens,
            "text": self.text,
            "finish_reason": self.finish_reason,
            "prompt_tokens": self.prompt_tokens,
            "completion_tokens": self.completion_tokens,
        }


class LambdaRuntime:
    """Load one worker YAML and reuse weights while resetting request state."""

    def __init__(
        self,
        config: WorkerConfig,
        *,
        runtime_factory: Callable[[], Runtime] = CachedRuntime,
    ) -> None:
        self._config = config
        self._runtime = runtime_factory()
        self._loaded = False
        self._lock = threading.Lock()

    @classmethod
    def from_env(cls) -> LambdaRuntime:
        path = os.environ.get("BATCHWRIGHT_WORKER_CONFIG", DEFAULT_CONFIG_PATH)
        return cls(load_worker_config(Path(path)))

    def generate(self, event: dict[str, Any]) -> dict[str, Any]:
        request = self._parse(event)
        with self._lock:
            self._ensure_loaded()
            tokens: list[dict[str, Any]] = []

            try:
                result = self._runtime.generate(
                    request,
                    lambda: False,
                    lambda delta: tokens.append({"token_id": delta.token_id, "text": delta.text}),
                )
            except GenerationError as exc:
                raise LambdaRequestError(exc.code, exc.message) from exc
            finally:
                reset = getattr(self._runtime, "reset", None)
                if reset is not None:
                    reset()

        return LambdaRuntimeResult(
            request_id=request.request_id,
            model=request.model_id,
            tokens=tokens,
            text=result.text,
            finish_reason=result.finish_reason,
            prompt_tokens=result.prompt_tokens,
            completion_tokens=result.completion_tokens,
        ).as_dict()

    def _ensure_loaded(self) -> None:
        if self._loaded:
            return

        model = self._config.model
        self._runtime.load(
            ModelConfig(
                model_path=model.path,
                model_id=model.model_id,
                device=model.device,
                dtype=model.dtype,
                max_model_len=model.max_model_len,
            )
        )
        self._loaded = True

    def _parse(self, event: dict[str, Any]) -> GenerationRequest:
        if not isinstance(event, dict):
            raise LambdaRequestError("invalid_request", "event must be an object")
        if event.get("version") != SUPPORTED_VERSION:
            raise LambdaRequestError("invalid_request", "unsupported envelope version")

        model = event.get("model")
        if model != self._config.model.model_id:
            raise LambdaRequestError("model_mismatch", "event model does not match worker config")

        request_id = event.get("request_id")
        if not isinstance(request_id, int) or isinstance(request_id, bool):
            raise LambdaRequestError("invalid_request", "request_id must be an integer")

        prompt = event.get("prompt")
        max_tokens = event.get("max_tokens")
        if not isinstance(prompt, str):
            raise LambdaRequestError("invalid_request", "prompt must be a string")

        if not isinstance(max_tokens, int) or isinstance(max_tokens, bool) or max_tokens <= 0:
            raise LambdaRequestError("invalid_request", "max_tokens must be a positive integer")

        temperature = event.get("temperature", 0.0)
        top_p = event.get("top_p", 1.0)
        seed = event.get("seed")
        if not isinstance(temperature, (int, float)) or isinstance(temperature, bool):
            raise LambdaRequestError("invalid_request", "temperature must be numeric")

        if not isinstance(top_p, (int, float)) or isinstance(top_p, bool):
            raise LambdaRequestError("invalid_request", "top_p must be numeric")

        if seed is not None and (not isinstance(seed, int) or isinstance(seed, bool)):
            raise LambdaRequestError("invalid_request", "seed must be an integer or null")

        return GenerationRequest(
            request_id=request_id,
            sequence_id=request_id,
            model_id=model,
            prompt=prompt,
            max_tokens=max_tokens,
            temperature=float(temperature),
            top_p=float(top_p),
            seed=seed,
        )


__all__ = [
    "DEFAULT_CONFIG_PATH",
    "LambdaRequestError",
    "LambdaRuntime",
    "LambdaRuntimeResult",
    "SUPPORTED_VERSION",
]
