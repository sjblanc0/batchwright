"""Per-sequence KV cache state and explicit sequence events."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from batchwright_worker.detokenizer import BufferedDetokenizer


@dataclass
class SequenceState:
    sequence_id: int
    request_id: int
    prompt_ids: list[int]
    generated_ids: list[int]
    cache: tuple[tuple[Any, Any], ...]
    last_token: int
    prompt_tokens: int
    completion_tokens: int
    max_tokens: int
    temperature: float
    top_p: float
    generator: Any
    detokenizer: BufferedDetokenizer
    finished: bool = False

    @property
    def cache_len(self) -> int:
        return int(self.cache[0][0].shape[2])


@dataclass(frozen=True)
class SequenceEvent:
    sequence_id: int
    request_id: int
    kind: str
    token_id: int = 0
    text: str = ""
    finish_reason: str = ""
    prompt_tokens: int = 0
    completion_tokens: int = 0
    code: str = ""
    message: str = ""

    @classmethod
    def token(cls, sequence_id: int, request_id: int, token_id: int, text: str):
        return cls(
            sequence_id=sequence_id,
            request_id=request_id,
            kind="token",
            token_id=token_id,
            text=text,
        )

    @classmethod
    def finished(
        cls,
        sequence_id: int,
        request_id: int,
        finish_reason: str,
        prompt_tokens: int,
        completion_tokens: int,
    ):
        return cls(
            sequence_id=sequence_id,
            request_id=request_id,
            kind="finished",
            finish_reason=finish_reason,
            prompt_tokens=prompt_tokens,
            completion_tokens=completion_tokens,
        )

    @classmethod
    def cancelled(
        cls,
        sequence_id: int,
        request_id: int,
        prompt_tokens: int,
        completion_tokens: int,
    ):
        return cls(
            sequence_id=sequence_id,
            request_id=request_id,
            kind="cancelled",
            finish_reason="cancelled",
            prompt_tokens=prompt_tokens,
            completion_tokens=completion_tokens,
        )

    @classmethod
    def error(cls, sequence_id: int, request_id: int, code: str, message: str):
        return cls(
            sequence_id=sequence_id,
            request_id=request_id,
            kind="error",
            code=code,
            message=message,
        )


__all__ = ["SequenceEvent", "SequenceState"]
