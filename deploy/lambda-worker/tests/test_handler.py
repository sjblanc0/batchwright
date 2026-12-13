from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import handler
from batchwright_worker.config import (
    ModelSection,
    RuntimeSection,
    TransportSection,
    WorkerConfig,
)
from batchwright_worker.lambda_runtime import LambdaRequestError, LambdaRuntime
from batchwright_worker.runtime import GenerationResult, TokenDelta


class FakeRuntime:
    def __init__(self) -> None:
        self.loaded_config = None
        self.reset_count = 0
        self.load_count = 0

    def load(self, config) -> None:
        self.loaded_config = config
        self.load_count += 1

    def metadata(self):
        return None

    def ready(self) -> bool:
        return True

    def generate(self, request, cancel_check, emit) -> GenerationResult:
        emit(TokenDelta(token_id=1, text="a"))
        emit(TokenDelta(token_id=2, text="b"))
        return GenerationResult(
            finish_reason="length",
            prompt_tokens=2,
            completion_tokens=2,
            text="ab",
        )

    def reset(self) -> None:
        self.reset_count += 1

    def close(self) -> None:
        pass


def worker_config() -> WorkerConfig:
    return WorkerConfig(
        model=ModelSection(
            model_id="tiny-lambda",
            path="/opt/models/tiny-lambda",
            device="cpu",
            dtype="float32",
            max_model_len=1024,
        ),
        runtime=RuntimeSection(
            max_sequences=1,
            max_tokens=2048,
            tokenizer_parallelism=False,
        ),
        transport=TransportSection(kind="stdio"),
    )


def event(request_id: int = 7) -> dict:
    return {
        "version": 1,
        "request_id": request_id,
        "model": "tiny-lambda",
        "prompt": "hello",
        "max_tokens": 2,
        "temperature": 0.0,
        "top_p": 1.0,
        "seed": 3,
    }


class LambdaRuntimeTests(unittest.TestCase):
    def test_generation_maps_tokens_and_resets_after_each_call(self) -> None:
        fake = FakeRuntime()
        runtime = LambdaRuntime(worker_config(), runtime_factory=lambda: fake)

        first = runtime.generate(event(1))
        second = runtime.generate(event(2))

        self.assertEqual(
            first["tokens"],
            [{"token_id": 1, "text": "a"}, {"token_id": 2, "text": "b"}],
        )
        self.assertEqual(first["text"], "ab")
        self.assertEqual(first["finish_reason"], "length")
        self.assertEqual(first["completion_tokens"], 2)
        self.assertEqual(second["request_id"], 2)
        self.assertEqual(fake.load_count, 1)
        self.assertEqual(fake.reset_count, 2)

    def test_rejects_wrong_model_and_invalid_limits(self) -> None:
        runtime = LambdaRuntime(worker_config(), runtime_factory=FakeRuntime)
        bad_model = event()
        bad_model["model"] = "other"

        with self.assertRaises(LambdaRequestError):
            runtime.generate(bad_model)
        bad_tokens = event()
        bad_tokens["max_tokens"] = 0

        with self.assertRaises(LambdaRequestError):
            runtime.generate(bad_tokens)

    def test_handler_uses_cached_runtime(self) -> None:
        fake = FakeRuntime()
        handler._RUNTIME = LambdaRuntime(worker_config(), runtime_factory=lambda: fake)

        response = handler.lambda_handler(event(), None)

        self.assertEqual(response["model"], "tiny-lambda")
        self.assertEqual(response["request_id"], 7)
        self.assertEqual(response["version"], 1)

    def test_handler_returns_error_envelope(self) -> None:
        handler._RUNTIME = LambdaRuntime(worker_config(), runtime_factory=FakeRuntime)
        bad = event()
        bad["model"] = "other"

        response = handler.lambda_handler(bad, None)
        self.assertEqual(response["error"]["code"], "model_mismatch")


if __name__ == "__main__":
    unittest.main()
