"""Incremental detokenization with no retractions."""

from __future__ import annotations

import codecs
from typing import Protocol

from batchwright_worker.tokenization import Tokenizer


class IncrementalDetokenizer(Protocol):
    """Text deltas that are always safe to append."""

    def push(self, token_id: int) -> str: ...

    def flush(self) -> str: ...

    @property
    def text(self) -> str: ...


class ByteDetokenizer:
    """Incremental UTF-8 decoding for byte-level fixture models."""

    def __init__(self) -> None:
        self._decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self._parts: list[str] = []

    def push(self, token_id: int) -> str:
        if not 0 <= token_id <= 255:
            raise ValueError(f"byte token out of range: {token_id}")
        delta = self._decoder.decode(bytes((token_id,)), final=False)
        self._parts.append(delta)
        return delta

    def flush(self) -> str:
        delta = self._decoder.decode(b"", final=True)
        self._parts.append(delta)
        return delta

    @property
    def text(self) -> str:
        return "".join(self._parts)


class BufferedDetokenizer:
    """Conservative detokenizer for tokenizers whose prefixes can revise.

    Token events still stream token IDs, but text is held back until termination.
    This guarantees that previously emitted text is never retracted.
    """

    def __init__(self, tokenizer: Tokenizer):
        self._tokenizer = tokenizer
        self._token_ids: list[int] = []
        self._flushed_text: str | None = None

    def push(self, token_id: int) -> str:
        if self._flushed_text is not None:
            raise RuntimeError("cannot push after detokenizer flush")
        self._token_ids.append(token_id)
        return ""

    def flush(self) -> str:
        if self._flushed_text is None:
            self._flushed_text = self._tokenizer.decode(self._token_ids)
            return self._flushed_text
        return ""

    @property
    def text(self) -> str:
        return self._flushed_text or ""


__all__ = ["BufferedDetokenizer", "ByteDetokenizer", "IncrementalDetokenizer"]
