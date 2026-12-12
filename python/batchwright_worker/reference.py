"""Full-recompute reference generation used as the correctness oracle."""

from __future__ import annotations

from collections.abc import Callable

import torch

from batchwright_worker.detokenizer import BufferedDetokenizer
from batchwright_worker.hf import LoadedHFModel
from batchwright_worker.runtime import (
    GenerationError,
    GenerationRequest,
    GenerationResult,
    TokenDelta,
)
from batchwright_worker.sampling import make_generator, sample_token


def generate_reference(
    loaded: LoadedHFModel,
    request: GenerationRequest,
    *,
    cancel_check: Callable[[], bool],
    emit: Callable[[TokenDelta], None],
) -> GenerationResult:
    """Generate without any KV cache, recomputing the full sequence each step."""
    if request.max_tokens <= 0:
        raise GenerationError("invalid_max_tokens", "max_tokens must be positive")

    prompt_ids = loaded.tokenizer.encode(request.prompt)
    if not prompt_ids:
        raise GenerationError("empty_prompt", "prompt encoded to zero tokens")

    if len(prompt_ids) >= loaded.max_model_len:
        raise GenerationError(
            "context_length_exceeded",
            f"prompt has {len(prompt_ids)} tokens but context limit is {loaded.max_model_len}",
        )

    prompt_token_count = len(prompt_ids)
    detokenizer = BufferedDetokenizer(loaded.tokenizer)
    generator = make_generator(loaded.device, request.seed)
    completion_tokens = 0
    finish_reason = "length"

    for _ in range(request.max_tokens):
        if cancel_check():
            finish_reason = "cancelled"
            break

        if len(prompt_ids) >= loaded.max_model_len:
            finish_reason = "length"
            break

        input_tensor = torch.tensor([prompt_ids], device=loaded.device, dtype=torch.long)
        with torch.inference_mode():
            output = loaded.model(input_ids=input_tensor, use_cache=False)

        logits = output.logits[0, -1]
        try:
            token_id = sample_token(
                logits,
                request.temperature,
                request.top_p,
                generator=generator,
            )
        except ValueError as exc:
            raise GenerationError("invalid_logits", str(exc)) from exc

        prompt_ids.append(token_id)
        completion_tokens += 1
        delta = detokenizer.push(token_id)
        emit(TokenDelta(token_id=token_id, text=delta))

        if loaded.eos_token_id is not None and token_id == loaded.eos_token_id:
            finish_reason = "stop"
            break

    tail = detokenizer.flush()
    if tail:
        emit(TokenDelta(token_id=-1, text=tail))

    return GenerationResult(
        finish_reason=finish_reason,
        prompt_tokens=prompt_token_count,
        completion_tokens=completion_tokens,
        text=detokenizer.text,
    )


__all__ = ["generate_reference"]
