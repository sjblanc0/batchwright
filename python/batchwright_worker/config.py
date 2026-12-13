"""Worker-local YAML configuration loaded on the worker machine."""

from __future__ import annotations

import os
import re
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import yaml

MAX_WORKER_CONFIG_BYTES = 1_048_576
MODEL_ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{0,63}$")
DTYPES = {"float32", "float16", "bfloat16"}


class WorkerConfigError(ValueError):
    """The worker YAML is missing required fields or is invalid."""


@dataclass(frozen=True)
class ModelSection:
    model_id: str
    path: str
    device: str
    dtype: str
    max_model_len: int


@dataclass(frozen=True)
class RuntimeSection:
    max_sequences: int
    max_tokens: int
    tokenizer_parallelism: bool


@dataclass(frozen=True)
class TlsSection:
    cert_path: str
    key_path: str
    client_ca_path: str | None = None


@dataclass(frozen=True)
class TransportSection:
    kind: str
    listen: str | None = None
    tls: TlsSection | None = None
    auth_token_env: str | None = None


@dataclass(frozen=True)
class WorkerConfig:
    model: ModelSection
    runtime: RuntimeSection
    transport: TransportSection


def _require_mapping(value: Any, field: str) -> Mapping[str, Any]:
    if not isinstance(value, Mapping):
        raise WorkerConfigError(f"{field} must be a mapping")
    return value


def _reject_unknown(mapping: Mapping[str, Any], allowed: set[str], field: str) -> None:
    unknown = sorted(set(mapping) - allowed)
    if unknown:
        raise WorkerConfigError(f"{field} has unknown fields: {', '.join(unknown)}")


def _positive_int(mapping: Mapping[str, Any], field: str, default: int | None = None) -> int:
    value = mapping.get(field, default)
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise WorkerConfigError(f"{field} must be a positive integer")
    return value


def _nonempty_str(mapping: Mapping[str, Any], field: str) -> str:
    value = mapping.get(field)
    if not isinstance(value, str) or not value:
        raise WorkerConfigError(f"{field} must be a non-empty string")
    return value


def load_worker_config(path: str | os.PathLike[str]) -> WorkerConfig:
    config_path = Path(path)
    metadata = config_path.stat()
    if metadata.st_size > MAX_WORKER_CONFIG_BYTES:
        raise WorkerConfigError("worker configuration is too large")

    raw = yaml.safe_load(config_path.read_text())
    root = _require_mapping(raw, "worker")
    _reject_unknown(root, {"model", "runtime", "transport"}, "worker")

    model_raw = _require_mapping(root.get("model"), "model")
    _reject_unknown(model_raw, {"id", "path", "device", "dtype", "max_model_len"}, "model")

    model_id = _nonempty_str(model_raw, "id")
    if not MODEL_ID_RE.fullmatch(model_id):
        raise WorkerConfigError("model.id is not a valid model ID")

    model_path = Path(_nonempty_str(model_raw, "path"))
    if not model_path.is_absolute():
        model_path = (config_path.parent / model_path).resolve()

    device = _nonempty_str(model_raw, "device")
    if device != "cpu" and not re.fullmatch(r"cuda(?::\d+)?", device):
        raise WorkerConfigError("model.device must be cpu, cuda, or cuda:<n>")

    dtype = _nonempty_str(model_raw, "dtype")
    if dtype not in DTYPES:
        raise WorkerConfigError(f"model.dtype must be one of {sorted(DTYPES)}")

    max_model_len = _positive_int(model_raw, "max_model_len")

    runtime_raw = _require_mapping(root.get("runtime", {}), "runtime")
    _reject_unknown(runtime_raw, {"cache", "tokenizer_parallelism"}, "runtime")

    cache_raw = _require_mapping(runtime_raw.get("cache", {}), "runtime.cache")
    _reject_unknown(cache_raw, {"max_sequences", "max_tokens"}, "runtime.cache")

    tokenizer_parallelism = runtime_raw.get("tokenizer_parallelism", False)
    if not isinstance(tokenizer_parallelism, bool):
        raise WorkerConfigError("runtime.tokenizer_parallelism must be a boolean")

    transport_raw = _require_mapping(root.get("transport", {"kind": "stdio"}), "transport")
    _reject_unknown(transport_raw, {"kind", "listen", "tls", "auth_token_env"}, "transport")

    kind = transport_raw.get("kind", "stdio")
    if kind not in {"stdio", "tcp"}:
        raise WorkerConfigError("transport.kind must be stdio or tcp")

    listen = transport_raw.get("listen")
    if kind == "tcp":
        if not isinstance(listen, str) or not listen:
            raise WorkerConfigError("transport.listen is required for tcp")
    elif listen is not None:
        raise WorkerConfigError("transport.listen is only valid for tcp")

    tls_raw = transport_raw.get("tls")
    tls = None
    if tls_raw is not None:
        tls_map = _require_mapping(tls_raw, "transport.tls")
        _reject_unknown(tls_map, {"cert_path", "key_path", "client_ca_path"}, "transport.tls")
        tls = TlsSection(
            cert_path=_nonempty_str(tls_map, "cert_path"),
            key_path=_nonempty_str(tls_map, "key_path"),
            client_ca_path=tls_map.get("client_ca_path"),
        )
        if kind != "tcp":
            raise WorkerConfigError("transport.tls requires transport.kind tcp")

    auth_token_env = transport_raw.get("auth_token_env")
    if auth_token_env is not None and (not isinstance(auth_token_env, str) or not auth_token_env):
        raise WorkerConfigError("transport.auth_token_env must be a non-empty string")

    return WorkerConfig(
        model=ModelSection(
            model_id=model_id,
            path=str(model_path),
            device=device,
            dtype=dtype,
            max_model_len=max_model_len,
        ),
        runtime=RuntimeSection(
            max_sequences=_positive_int(cache_raw, "max_sequences", 1),
            max_tokens=_positive_int(cache_raw, "max_tokens", max_model_len),
            tokenizer_parallelism=tokenizer_parallelism,
        ),
        transport=TransportSection(
            kind=kind,
            listen=listen,
            tls=tls,
            auth_token_env=auth_token_env,
        ),
    )


__all__ = [
    "MAX_WORKER_CONFIG_BYTES",
    "ModelSection",
    "RuntimeSection",
    "TlsSection",
    "TransportSection",
    "WorkerConfig",
    "WorkerConfigError",
    "load_worker_config",
]
