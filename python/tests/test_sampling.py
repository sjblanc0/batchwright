from __future__ import annotations

import math

import pytest
import torch
from batchwright_worker.sampling import make_generator, sample_token


def test_greedy_uses_argmax() -> None:
    logits = torch.tensor([0.1, 9.0, 0.2], dtype=torch.float32)

    assert sample_token(logits, temperature=0, top_p=1) == 1


def test_top_p_keeps_first_token_crossing_threshold() -> None:
    logits = torch.tensor([10.0, 9.0, 0.0], dtype=torch.float32)

    for _ in range(20):
        assert sample_token(logits, temperature=1.0, top_p=0.1) == 0


def test_seeded_sampling_repeats() -> None:
    logits = torch.tensor([0.1, 0.2, 0.3, 0.4], dtype=torch.float32)
    first = make_generator(torch.device("cpu"), 123)
    second = make_generator(torch.device("cpu"), 123)
    assert first is not None and second is not None

    first_sequence = [
        sample_token(logits, temperature=1.0, top_p=1.0, generator=first) for _ in range(10)
    ]

    second_sequence = [
        sample_token(logits, temperature=1.0, top_p=1.0, generator=second) for _ in range(10)
    ]

    assert first_sequence == second_sequence


@pytest.mark.parametrize(
    ("temperature", "top_p"),
    [
        (-0.1, 1.0),
        (math.inf, 1.0),
        (math.nan, 1.0),
        (1.0, 0.0),
        (1.0, 1.1),
        (1.0, math.nan),
    ],
)
def test_invalid_sampling_parameters(temperature: float, top_p: float) -> None:
    with pytest.raises(ValueError):
        sample_token(torch.tensor([0.0, 1.0]), temperature, top_p)


@pytest.mark.parametrize(
    "logits",
    [
        torch.tensor([0.0, math.nan]),
        torch.tensor([0.0, math.inf]),
        torch.tensor([0.0, -math.inf]),
    ],
)
def test_non_finite_logits_are_rejected(logits: torch.Tensor) -> None:
    with pytest.raises(ValueError):
        sample_token(logits, temperature=0, top_p=1)


def test_sampling_requires_one_dimensional_logits() -> None:
    with pytest.raises(ValueError):
        sample_token(torch.zeros((2, 3)), temperature=0, top_p=1)
