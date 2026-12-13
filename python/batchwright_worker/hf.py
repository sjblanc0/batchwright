"""Local Hugging Face model loading and validation."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Any

from batchwright_worker.runtime import GenerationError, ModelConfig, ModelMetadata
from batchwright_worker.tokenization import HFTokenizer

DType = Any


@dataclass(frozen=True)
class LoadedHFModel:
    model: Any
    tokenizer: HFTokenizer
    metadata: ModelMetadata
    max_model_len: int
    eos_token_id: int | None
    device: Any


def _dtype_map(torch: Any, dtype: str) -> DType:
    mapping = {
        "float32": torch.float32,
        "float16": torch.float16,
        "bfloat16": torch.bfloat16,
    }
    try:
        return mapping[dtype]
    except KeyError as exc:
        raise GenerationError("unsupported_dtype", f"unsupported dtype: {dtype}") from exc


def load_hf_model(config: ModelConfig) -> LoadedHFModel:
    """Load one local causal LM, validate it, and run a finite-logit check."""
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    model_path = Path(config.model_path)
    if not model_path.is_dir():
        raise GenerationError("model_not_found", f"local model directory not found: {model_path}")

    device = torch.device(config.device)
    if device.type == "cuda" and not torch.cuda.is_available():
        raise GenerationError("device_unavailable", "CUDA was requested but is unavailable")

    dtype = _dtype_map(torch, config.dtype)

    try:
        tokenizer = AutoTokenizer.from_pretrained(
            str(model_path),
            local_files_only=True,
            trust_remote_code=False,
        )

        model = AutoModelForCausalLM.from_pretrained(
            str(model_path),
            local_files_only=True,
            trust_remote_code=False,
        )
    except Exception as exc:  # noqa: BLE001 - sanitized into a model load error
        raise GenerationError("model_load_failed", str(exc)) from exc

    model.to(device=device, dtype=dtype)
    model.eval()
    model.requires_grad_(False)

    model_max = getattr(model.config, "max_position_embeddings", None)
    if model_max is None:
        model_max = getattr(tokenizer, "model_max_length", config.max_model_len)
    if model_max is None or int(model_max) > 1_000_000:
        model_max = config.max_model_len

    if config.max_model_len > int(model_max):
        raise GenerationError(
            "context_limit_mismatch",
            f"configured max_model_len {config.max_model_len} exceeds model limit {model_max}",
        )

    eos_value = getattr(model.config, "eos_token_id", None)
    if isinstance(eos_value, (list, tuple)):
        eos_value = eos_value[0] if eos_value else None
    if eos_value is None:
        eos_value = getattr(tokenizer, "eos_token_id", None)
    eos_token_id = int(eos_value) if eos_value is not None else None

    tokenizer_adapter = HFTokenizer(tokenizer)
    vocab_size = int(getattr(model.config, "vocab_size", len(tokenizer)))

    metadata = ModelMetadata(
        model_id=config.model_id,
        device=str(device),
        dtype=config.dtype,
        max_model_len=config.max_model_len,
        vocab_size=vocab_size,
        eos_token_id=eos_token_id,
    )

    check_ids = tokenizer_adapter.encode("a")
    if not check_ids:
        check_ids = [0]
    check_ids = check_ids[: config.max_model_len]

    try:
        with torch.inference_mode():
            output = model(
                input_ids=torch.tensor([check_ids], device=device, dtype=torch.long),
                use_cache=False,
            )

        logits = output.logits[0, -1]
        if not bool(torch.isfinite(logits).all()):
            raise GenerationError("model_self_check_failed", "model produced non-finite logits")
    except GenerationError:
        raise
    except Exception as exc:  # noqa: BLE001 - sanitized self-check failure
        raise GenerationError("model_self_check_failed", str(exc)) from exc

    return LoadedHFModel(
        model=model,
        tokenizer=tokenizer_adapter,
        metadata=metadata,
        max_model_len=config.max_model_len,
        eos_token_id=eos_token_id,
        device=device,
    )


__all__ = ["LoadedHFModel", "load_hf_model"]


def _legacy_cache(past_key_values: Any) -> tuple[tuple[Any, Any], ...]:
    """Return a legacy tuple cache from the loaded model's cache object."""
    if hasattr(past_key_values, "to_legacy_cache"):
        return past_key_values.to_legacy_cache()
    return tuple(past_key_values)


def prefill_forward(
    loaded: LoadedHFModel,
    token_ids: list[int],
) -> tuple[Any, tuple[tuple[Any, Any], ...]]:
    """Run one full prompt and return last-token logits plus a legacy KV cache."""
    import torch

    if not token_ids:
        raise GenerationError("empty_prompt", "prompt encoded to zero tokens")
    input_ids = torch.tensor([token_ids], device=loaded.device, dtype=torch.long)
    attention_mask = torch.ones_like(input_ids)

    try:
        with torch.inference_mode():
            output = loaded.model(
                input_ids=input_ids,
                attention_mask=attention_mask,
                use_cache=True,
            )
    except Exception as exc:  # noqa: BLE001 - request-local execution failure
        raise GenerationError("model_execution_failed", str(exc)) from exc

    cache = _legacy_cache(output.past_key_values)
    return output.logits[0, -1], cache


def decode_forward(
    loaded: LoadedHFModel,
    caches: list[tuple[tuple[Any, Any], ...]],
    last_tokens: list[int],
    positions: list[int],
) -> tuple[Any, list[tuple[tuple[Any, Any], ...]]]:
    """Run one real batched decode step with left-padded per-sequence caches.

    The returned caches remove padding and contain each sequence's new key/value.
    This is a contiguous-cache V0, not PagedAttention.
    """
    import torch
    from transformers import DynamicCache

    if not caches:
        raise GenerationError("invalid_decode", "decode requires at least one cache")

    if len(caches) != len(last_tokens) or len(caches) != len(positions):
        raise GenerationError("invalid_decode", "decode batch dimensions differ")

    layers = len(caches[0])
    if any(len(cache) != layers for cache in caches):
        raise GenerationError("invalid_decode", "decode cache layer counts differ")

    lengths = [int(cache[0][0].shape[2]) for cache in caches]
    max_len = max(lengths)
    batch = len(caches)
    legacy_layers = []

    for layer in range(layers):
        keys = []
        values = []

        for cache in caches:
            key, value = cache[layer]
            if key.shape[0] != 1 or value.shape[0] != 1:
                raise GenerationError("invalid_decode", "per-sequence cache batch is not one")
            pad = max_len - int(key.shape[2])
            if pad:
                key = torch.cat(
                    [
                        torch.zeros(
                            (1, key.shape[1], pad, key.shape[3]),
                            dtype=key.dtype,
                            device=key.device,
                        ),
                        key,
                    ],
                    dim=2,
                )
                value = torch.cat(
                    [
                        torch.zeros(
                            (1, value.shape[1], pad, value.shape[3]),
                            dtype=value.dtype,
                            device=value.device,
                        ),
                        value,
                    ],
                    dim=2,
                )
            keys.append(key)
            values.append(value)

        legacy_layers.append((torch.cat(keys, dim=0), torch.cat(values, dim=0)))

    past_key_values = DynamicCache.from_legacy_cache(tuple(legacy_layers))
    input_ids = torch.tensor(last_tokens, device=loaded.device, dtype=torch.long).unsqueeze(1)
    attention_mask = torch.zeros((batch, max_len + 1), device=loaded.device, dtype=torch.long)

    for index, length in enumerate(lengths):
        attention_mask[index, max_len - length :] = 1

    position_ids = torch.tensor(positions, device=loaded.device, dtype=torch.long).unsqueeze(1)
    cache_position = torch.tensor([max_len], device=loaded.device, dtype=torch.long)

    try:
        with torch.inference_mode():
            output = loaded.model(
                input_ids=input_ids,
                attention_mask=attention_mask,
                position_ids=position_ids,
                past_key_values=past_key_values,
                cache_position=cache_position,
                use_cache=True,
            )
    except Exception as exc:  # noqa: BLE001 - request-local execution failure
        raise GenerationError("model_execution_failed", str(exc)) from exc

    updated = _legacy_cache(output.past_key_values)
    split_caches: list[tuple[tuple[Any, Any], ...]] = []
    for index, length in enumerate(lengths):
        start = max_len - length
        split_caches.append(
            tuple(
                (
                    key[index : index + 1, :, start:, :],
                    value[index : index + 1, :, start:, :],
                )
                for key, value in updated
            )
        )
    return output.logits[:, -1, :], split_caches


__all__ = [
    "LoadedHFModel",
    "decode_forward",
    "load_hf_model",
    "prefill_forward",
]
