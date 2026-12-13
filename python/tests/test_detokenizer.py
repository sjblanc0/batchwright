from __future__ import annotations

from batchwright_worker.detokenizer import BufferedDetokenizer, ByteDetokenizer
from batchwright_worker.tokenization import HFTokenizer


def test_utf8_split_across_byte_tokens() -> None:
    detokenizer = ByteDetokenizer()

    assert detokenizer.push(0xC3) == ""
    assert detokenizer.push(0xA9) == "é"
    assert detokenizer.flush() == ""
    assert detokenizer.text == "é"


def test_invalid_byte_never_retracts_text() -> None:
    detokenizer = ByteDetokenizer()
    detokenizer.push(ord("a"))
    before = detokenizer.text

    detokenizer.push(0xFF)
    assert detokenizer.text.startswith(before)

    detokenizer.flush()

    assert detokenizer.text.startswith(before)


def test_byte_token_range_is_enforced() -> None:
    detokenizer = ByteDetokenizer()

    try:
        detokenizer.push(256)
    except ValueError:
        pass
    else:
        raise AssertionError("expected a range error")


class RevisingTokenizer:
    def __init__(self) -> None:
        self.calls = 0

    def decode(self, token_ids: list[int]) -> str:
        self.calls += 1
        return "final text"


def test_buffered_detokenizer_never_emits_before_flush() -> None:
    tokenizer = RevisingTokenizer()
    detokenizer = BufferedDetokenizer(tokenizer)  # type: ignore[arg-type]

    assert detokenizer.push(1) == ""
    assert detokenizer.push(2) == ""
    assert detokenizer.text == ""
    assert detokenizer.flush() == "final text"
    assert tokenizer.calls == 1

    assert detokenizer.flush() == ""


class FakeHF:
    eos_token_id = 2

    def __init__(self) -> None:
        self.skip_special_tokens = False

    def __len__(self) -> int:
        return 3

    def encode(self, text: str, add_special_tokens: bool = True) -> list[int]:
        assert text == "hello"
        assert add_special_tokens is True
        return [1, 2]

    def decode(self, token_ids: list[int], skip_special_tokens: bool = False) -> str:
        assert token_ids == [1, 2]
        self.skip_special_tokens = skip_special_tokens
        return "hello"


def test_hf_tokenizer_suppresses_special_tokens() -> None:
    fake = FakeHF()
    tokenizer = HFTokenizer(fake)

    assert tokenizer.encode("hello") == [1, 2]
    assert tokenizer.decode([1, 2]) == "hello"
    assert fake.skip_special_tokens is True
    assert tokenizer.vocab_size == 3
    assert tokenizer.eos_token_id == 2
