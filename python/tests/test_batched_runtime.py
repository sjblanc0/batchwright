from __future__ import annotations

import tempfile

import pytest
from batchwright_worker.batched import BatchedModel
from batchwright_worker.hf import load_hf_model
from batchwright_worker.runtime import GenerationError, GenerationRequest, ModelConfig
from fixtures import FIXTURE_MAX_MODEL_LEN, FIXTURE_MODEL_ID, build_fixture_model


def loaded_model(directory: str):
    build_fixture_model(directory)

    return load_hf_model(
        ModelConfig(
            model_path=directory,
            model_id=FIXTURE_MODEL_ID,
            device="cpu",
            dtype="float32",
            max_model_len=FIXTURE_MAX_MODEL_LEN,
        )
    )


def request(sequence_id: int, prompt: str, *, max_tokens: int = 5, seed: int | None = 7):
    return GenerationRequest(
        request_id=sequence_id + 100,
        sequence_id=sequence_id,
        model_id=FIXTURE_MODEL_ID,
        prompt=prompt,
        max_tokens=max_tokens,
        temperature=0.0,
        top_p=1.0,
        seed=seed,
    )


def test_three_sequences_overlap_with_explicit_membership() -> None:
    with tempfile.TemporaryDirectory() as directory:
        model = BatchedModel(loaded_model(directory))

        for sequence_id, prompt in [(1, "a"), (2, "bc"), (3, "def")]:
            assert model.prefill(request(sequence_id, prompt))[0].kind == "token"

        assert model.active_sequence_ids() == [1, 2, 3]

        events = model.decode([3, 1, 2])
        tokens = [event for event in events if event.kind == "token"]
        assert {event.request_id for event in tokens} == {101, 102, 103}
        assert [event.request_id for event in tokens] == [101, 102, 103]
        assert model.active_sequence_ids() == [1, 2, 3]

        with pytest.raises(GenerationError):
            model.decode([1, 1])

        with pytest.raises(GenerationError):
            model.decode([99])


def test_finish_and_cancel_release_capacity() -> None:
    with tempfile.TemporaryDirectory() as directory:
        model = BatchedModel(loaded_model(directory))
        model.prefill(request(1, "a", max_tokens=2))

        terminal = model.decode([1])
        assert any(event.kind == "finished" for event in terminal)
        assert model.active_sequence_ids() == []

        model.prefill(request(2, "bc", max_tokens=10))
        assert model.active_sequence_ids() == [2]

        cancelled = model.cancel(2)
        assert cancelled and cancelled[0].kind == "cancelled"
        assert model.active_sequence_ids() == []


def test_each_request_has_its_own_seeded_generator() -> None:
    with tempfile.TemporaryDirectory() as directory:
        model = BatchedModel(loaded_model(directory))

        first = model.prefill(request(1, "same", seed=42))
        second = model.prefill(request(2, "same", seed=42))
        assert first[0].token_id == second[0].token_id

        first_decode = model.decode([1])
        second_decode = model.decode([2])
        first_token = next(event.token_id for event in first_decode if event.kind == "token")
        second_token = next(event.token_id for event in second_decode if event.kind == "token")
        assert first_token == second_token

        model.cancel(1)
        model.cancel(2)
