from __future__ import annotations

from pathlib import Path

import pytest
from batchwright_worker.config import WorkerConfigError, load_worker_config


def write_config(tmp_path: Path, body: str) -> Path:
    path = tmp_path / "worker.yaml"
    path.write_text(body)

    return path


def valid_body() -> str:
    return """
model:
  id: fixture-model
  path: model
  device: cpu
  dtype: float32
  max_model_len: 64
runtime:
  cache:
    max_sequences: 4
    max_tokens: 256
  tokenizer_parallelism: false
transport:
  kind: stdio
"""


def test_loads_relative_model_path(tmp_path: Path) -> None:
    path = write_config(tmp_path, valid_body())

    config = load_worker_config(path)

    assert config.model.model_id == "fixture-model"
    assert config.model.path == str((tmp_path / "model").resolve())
    assert config.runtime.max_sequences == 4
    assert config.transport.kind == "stdio"


def test_rejects_unknown_fields(tmp_path: Path) -> None:
    path = write_config(
        tmp_path,
        valid_body().replace("  max_model_len: 64", "  max_model_len: 64\n  nope: true"),
    )

    with pytest.raises(WorkerConfigError):
        load_worker_config(path)


def test_tcp_requires_listen(tmp_path: Path) -> None:
    path = write_config(tmp_path, valid_body().replace("  kind: stdio", "  kind: tcp"))

    with pytest.raises(WorkerConfigError):
        load_worker_config(path)


def test_tcp_accepts_tls_and_auth(tmp_path: Path) -> None:
    path = write_config(
        tmp_path,
        valid_body().replace(
            "  kind: stdio",
            "  kind: tcp\n  listen: 127.0.0.1:0\n  auth_token_env: WORKER_TOKEN\n"
            "  tls:\n    cert_path: /tmp/cert.pem\n    key_path: /tmp/key.pem",
        ),
    )

    config = load_worker_config(path)

    assert config.transport.listen == "127.0.0.1:0"
    assert config.transport.auth_token_env == "WORKER_TOKEN"
    assert config.transport.tls is not None


def test_invalid_dtype_is_rejected(tmp_path: Path) -> None:
    path = write_config(tmp_path, valid_body().replace("dtype: float32", "dtype: int8"))

    with pytest.raises(WorkerConfigError):
        load_worker_config(path)


def test_stdio_rejects_listen(tmp_path: Path) -> None:
    path = write_config(
        tmp_path,
        valid_body().replace("  kind: stdio", "  kind: stdio\n  listen: 127.0.0.1:1"),
    )

    with pytest.raises(WorkerConfigError):
        load_worker_config(path)
