"""AWS Lambda entry point for one request-scoped generation."""

from __future__ import annotations

import os
from typing import Any

from batchwright_worker.config import load_worker_config
from batchwright_worker.lambda_runtime import LambdaRequestError, LambdaRuntime

_RUNTIME: LambdaRuntime | None = None


def _runtime() -> LambdaRuntime:
    global _RUNTIME
    if _RUNTIME is None:
        path = os.environ.get("BATCHWRIGHT_WORKER_CONFIG", "/var/task/worker.yaml")
        _RUNTIME = LambdaRuntime(load_worker_config(path))

    return _RUNTIME


def lambda_handler(event: dict[str, Any], _context: Any) -> dict[str, Any]:
    try:
        return _runtime().generate(event)
    except LambdaRequestError as exc:
        return {"error": {"code": exc.code, "message": exc.message}}
