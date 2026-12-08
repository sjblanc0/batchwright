from __future__ import annotations

from collections.abc import Callable
from types import SimpleNamespace

import pytest
import torch
from batchwright_worker.hf import LoadedHFModel
from batchwright_worker.reference import generate_reference
from batchwright_worker.runtime import (
    GenerationError,
    GenerationRequest,
    ModelMetadata,
    TokenDelta,
)
from batchwright_worker.tokenization import ByteTokenizer


class FakeModel:
    def __init__(self, next_token: int, vocab_size: int = 256):
        self.next_token = next_token
        self.vocab_size = vocab_size

    def __call__(self, input_ids: torch.Tensor, use_cache: bool = False):
        assert use_cache is False

        logits = torch.full(
            (1, input_ids.shape[1], self.vocab_size),
            -100.0,
            dtype=torch.float32,
            device=input_ids.device,
        )
        logits[0, -1, self.next_token] = 100.0

        return SimpleNamespace(logits=logits)


def make_loaded(
    *,
    next_token: int = 1,
    eos_token_id: int | None = None,
    max_model_len: int = 10,
    model: FakeModel | None = None,
) -> LoadedHFModel:
    tokenizer = ByteTokenizer()
    metadata = ModelMetadata(
        model_id="fixture-model",
        device="cpu",
        dtype="float32",
        max_model_len=max_model_len,
        vocab_size=256,
        eos_token_id=eos_token_id,
    )

    return LoadedHFModel(
        model=model or FakeModel(next_token),
        tokenizer=tokenizer,  # type: ignore[arg-type]
        metadata=metadata,
        max_model_len=max_model_len,
        eos_token_id=eos_token_id,
        device=torch.device("cpu"),
    )


def make_request(
    *,
    prompt: str = "abc",
    max_tokens: int = 3,
    seed: int | None = None,
) -> GenerationRequest:
    return GenerationRequest(
        request_id=1,
        sequence_id=1,
        model_id="fixture-model",
        prompt=prompt,
        max_tokens=max_tokens,
        temperature=0,
        top_p=1,
        seed=seed,
    )


def run_generation(
    loaded: LoadedHFModel,
    request: GenerationRequest,
    *,
    cancel_check: Callable[[], bool] | None = None,
):
    events: list[TokenDelta] = []
    result = generate_reference(
        loaded,
        request,
        cancel_check=cancel_check or (lambda: False),
        emit=events.append,
    )

    return events, result


def test_length_finish_and_token_events() -> None:
    loaded = make_loaded(next_token=1, max_model_len=10)

    events, result = run_generation(loaded, make_request(max_tokens=3))

    assert result.finish_reason == "length"
    assert result.prompt_tokens == 3
    assert result.completion_tokens == 3
    assert [event.token_id for event in events if event.token_id >= 0] == [1, 1, 1]
    assert events[-1].token_id == -1
    assert events[-1].text


def test_eos_finishes_with_stop() -> None:
    loaded = make_loaded(next_token=5, eos_token_id=5, max_model_len=10)

    events, result = run_generation(loaded, make_request(max_tokens=5))

    assert result.finish_reason == "stop"
    assert result.completion_tokens == 1
    assert [event.token_id for event in events if event.token_id >= 0] == [5]


def test_cancelled_after_one_token() -> None:
    loaded = make_loaded(next_token=1, max_model_len=10)
    checks = 0

    def cancel_check() -> bool:
        nonlocal checks
        checks += 1
        return checks > 1

    events, result = run_generation(
        loaded,
        make_request(max_tokens=5),
        cancel_check=cancel_check,
    )

    assert result.finish_reason == "cancelled"
    assert result.completion_tokens == 1
    assert [event.token_id for event in events if event.token_id >= 0] == [1]


def test_empty_prompt_is_rejected() -> None:
    loaded = make_loaded()

    with pytest.raises(GenerationError) as error:
        run_generation(loaded, make_request(prompt=""))

    assert error.value.code == "empty_prompt"


def test_prompt_over_context_is_rejected() -> None:
    loaded = make_loaded(max_model_len=3)

    with pytest.raises(GenerationError) as error:
        run_generation(loaded, make_request(prompt="abcd"))

    assert error.value.code == "context_length_exceeded"


def test_non_finite_logits_are_reported_as_generation_error() -> None:
    class BadModel(FakeModel):
        def __call__(self, input_ids: torch.Tensor, use_cache: bool = False):
            logits = torch.full(
                (1, input_ids.shape[1], self.vocab_size),
                float("nan"),
                dtype=torch.float32,
                device=input_ids.device,
            )
            return SimpleNamespace(logits=logits)

    loaded = make_loaded(model=BadModel(1))

    with pytest.raises(GenerationError) as error:
        run_generation(loaded, make_request())

    assert error.value.code == "invalid_logits"
