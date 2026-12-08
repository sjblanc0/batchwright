"""Tokenizer interfaces used by the reference runtime."""

from __future__ import annotations

from typing import Any, Protocol


class Tokenizer(Protocol):
    """Minimal tokenizer contract for generation."""

    @property
    def vocab_size(self) -> int: ...

    @property
    def eos_token_id(self) -> int | None: ...

    def encode(self, text: str) -> list[int]: ...

    def decode(self, token_ids: list[int]) -> str: ...


class ByteTokenizer:
    """Deterministic byte-level tokenizer used by tiny fixtures."""

    vocab_size = 256
    eos_token_id = None

    def encode(self, text: str) -> list[int]:
        return list(text.encode("utf-8"))

    def decode(self, token_ids: list[int]) -> str:
        return bytes(token_ids).decode("utf-8", errors="replace")


class HFTokenizer:
    """Adapter around a local Hugging Face tokenizer."""

    def __init__(self, tokenizer: Any):
        self._tokenizer = tokenizer

    @property
    def vocab_size(self) -> int:
        return int(len(self._tokenizer))

    @property
    def eos_token_id(self) -> int | None:
        value = getattr(self._tokenizer, "eos_token_id", None)
        return int(value) if value is not None else None

    def encode(self, text: str) -> list[int]:
        return [int(token) for token in self._tokenizer.encode(text, add_special_tokens=True)]

    def decode(self, token_ids: list[int]) -> str:
        return str(self._tokenizer.decode(token_ids, skip_special_tokens=True))


__all__ = ["ByteTokenizer", "HFTokenizer", "Tokenizer"]
