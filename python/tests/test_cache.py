from __future__ import annotations

import tempfile

import pytest
import torch
from batchwright_worker.batched import BatchedModel
from batchwright_worker.hf import decode_forward, load_hf_model, prefill_forward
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


def test_cached_prefill_and_batched_decode_match_individual_decode() -> None:
    with tempfile.TemporaryDirectory() as directory:
        loaded = loaded_model(directory)
        first_logits, first_cache = prefill_forward(loaded, [1, 2, 3])
        second_logits, second_cache = prefill_forward(loaded, [4, 5])

        batch_logits, batch_caches = decode_forward(
            loaded,
            [first_cache, second_cache],
            [10, 11],
            [3, 2],
        )
        first_individual, first_updated = decode_forward(loaded, [first_cache], [10], [3])
        second_individual, second_updated = decode_forward(loaded, [second_cache], [11], [2])

        assert torch.allclose(batch_logits[0], first_individual[0], atol=1e-5, rtol=0)
        assert torch.allclose(batch_logits[1], second_individual[0], atol=1e-5, rtol=0)

        for (batch_key, batch_value), (_first_key, _first_value), (
            _second_key,
            _second_value,
        ) in zip(batch_caches[0], first_updated[0], second_updated[0], strict=True):
            assert batch_key.shape[2] == 4
            assert batch_value.shape[2] == 4

        assert first_updated[0][0][0].shape[2] == 4
        assert second_updated[0][0][0].shape[2] == 3


def test_explicit_sequence_membership_and_cleanup() -> None:
    with tempfile.TemporaryDirectory() as directory:
        loaded = loaded_model(directory)
        model = BatchedModel(loaded)
        request = GenerationRequest(
            request_id=7,
            sequence_id=11,
            model_id=FIXTURE_MODEL_ID,
            prompt="abc",
            max_tokens=4,
            temperature=0.0,
            top_p=1.0,
            seed=3,
        )

        first = model.prefill(request)
        assert first[0].kind == "token"
        assert model.active_sequence_ids() == [11]

        events = model.decode([11])
        assert any(event.kind == "token" for event in events)

        model.cancel(11)
        assert model.active_sequence_ids() == []

        with pytest.raises(GenerationError):
            model.decode([11])

        with pytest.raises(GenerationError):
            model.decode([11, 11])


def test_context_limit_before_prefill() -> None:
    with tempfile.TemporaryDirectory() as directory:
        loaded = loaded_model(directory)
        model = BatchedModel(loaded)
        request = GenerationRequest(
            request_id=1,
            sequence_id=1,
            model_id=FIXTURE_MODEL_ID,
            prompt="x" * FIXTURE_MAX_MODEL_LEN,
            max_tokens=1,
            temperature=0.0,
            top_p=1.0,
            seed=None,
        )

        with pytest.raises(GenerationError) as error:
            model.prefill(request)

        assert error.value.code == "context_length_exceeded"
