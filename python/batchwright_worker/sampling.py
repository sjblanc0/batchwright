"""Greedy, temperature, top-p, and seeded sampling."""

from __future__ import annotations

import math

import torch


def validate_sampling(temperature: float, top_p: float) -> None:
    if not math.isfinite(temperature) or temperature < 0:
        raise ValueError("temperature must be finite and non-negative")

    if not math.isfinite(top_p) or not 0 < top_p <= 1:
        raise ValueError("top_p must be finite and in (0, 1]")


def make_generator(device: torch.device, seed: int | None) -> torch.Generator | None:
    if seed is None:
        return None
    generator = torch.Generator(device=device)
    generator.manual_seed(seed)
    return generator


def sample_token(
    logits: torch.Tensor,
    temperature: float,
    top_p: float,
    generator: torch.Generator | None = None,
) -> int:
    """Select one vocabulary token from a one-dimensional logits tensor."""
    if logits.ndim != 1:
        raise ValueError("logits must be one-dimensional")

    validate_sampling(temperature, top_p)

    values = logits.detach().to(device=logits.device, dtype=torch.float32)
    if not bool(torch.isfinite(values).all()):
        raise ValueError("logits contain NaN or Inf")

    if temperature == 0:
        return int(torch.argmax(values).item())

    scaled = values / temperature
    if not bool(torch.isfinite(scaled).all()):
        raise ValueError("scaled logits contain NaN or Inf")

    if top_p < 1:
        sorted_logits, sorted_indices = torch.sort(scaled, descending=True)
        probabilities = torch.softmax(sorted_logits, dim=-1)
        cumulative = torch.cumsum(probabilities, dim=-1)

        remove = cumulative > top_p
        shifted_remove = remove.clone()
        shifted_remove[1:] = remove[:-1]
        shifted_remove[0] = False

        sorted_logits = sorted_logits.masked_fill(shifted_remove, float("-inf"))
        probabilities = torch.softmax(sorted_logits, dim=-1)
        selected = int(torch.multinomial(probabilities, 1, generator=generator).item())
        return int(sorted_indices[selected].item())

    probabilities = torch.softmax(scaled, dim=-1)
    return int(torch.multinomial(probabilities, 1, generator=generator).item())


__all__ = ["make_generator", "sample_token", "validate_sampling"]
