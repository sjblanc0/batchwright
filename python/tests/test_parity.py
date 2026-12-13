from __future__ import annotations

import tempfile

import pytest
from batchwright_worker.batched import CachedRuntime
from batchwright_worker.hf import load_hf_model
from batchwright_worker.reference import generate_reference
from batchwright_worker.runtime import GenerationError, GenerationRequest, ModelConfig, TokenDelta
from fixtures import FIXTURE_MAX_MODEL_LEN, FIXTURE_MODEL_ID, build_fixture_model


def config(directory: str) -> ModelConfig:
    return ModelConfig(
        model_path=directory,
        model_id=FIXTURE_MODEL_ID,
        device="cpu",
        dtype="float32",
        max_model_len=FIXTURE_MAX_MODEL_LEN,
    )


def token_ids(events: list[TokenDelta]) -> list[int]:
    return [event.token_id for event in events if event.token_id >= 0]


def test_cached_serial_matches_reference_greedy() -> None:
    with tempfile.TemporaryDirectory() as directory:
        build_fixture_model(directory)

        loaded = load_hf_model(config(directory))
        request = GenerationRequest(
            request_id=1,
            sequence_id=2,
            model_id=FIXTURE_MODEL_ID,
            prompt="Once upon",
            max_tokens=5,
            temperature=0.0,
            top_p=1.0,
            seed=None,
        )

        reference_events: list[TokenDelta] = []
        reference = generate_reference(
            loaded,
            request,
            cancel_check=lambda: False,
            emit=reference_events.append,
        )

        runtime = CachedRuntime()
        runtime.load(config(directory))
        cached_events: list[TokenDelta] = []
        cached = runtime.generate(
            request,
            lambda: False,
            cached_events.append,
        )
        runtime.close()

        assert token_ids(cached_events) == token_ids(reference_events)
        assert cached.finish_reason == reference.finish_reason
        assert cached.prompt_tokens == reference.prompt_tokens
        assert cached.completion_tokens == reference.completion_tokens
        assert cached.text == reference.text


def test_cached_context_limit_matches_reference_error() -> None:
    with tempfile.TemporaryDirectory() as directory:
        build_fixture_model(directory)
        runtime = CachedRuntime()
        runtime.load(config(directory))

        request = GenerationRequest(
            request_id=1,
            sequence_id=2,
            model_id=FIXTURE_MODEL_ID,
            prompt="x" * FIXTURE_MAX_MODEL_LEN,
            max_tokens=1,
            temperature=0.0,
            top_p=1.0,
            seed=None,
        )

        with pytest.raises(GenerationError) as error:
            runtime.generate(request, lambda: False, lambda _: None)
        assert error.value.code == "context_length_exceeded"

        runtime.close()
