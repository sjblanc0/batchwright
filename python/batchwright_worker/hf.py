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
