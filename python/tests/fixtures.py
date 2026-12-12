"""Genuine local Hugging Face fixtures for offline worker tests."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import torch
from tokenizers import Tokenizer, decoders, models, pre_tokenizers
from transformers import LlamaConfig, LlamaForCausalLM, PreTrainedTokenizerFast

FIXTURE_MODEL_ID = "fixture-model"
FIXTURE_MAX_MODEL_LEN = 64


@dataclass(frozen=True)
class FixtureModel:
    path: Path
    model_id: str
    max_model_len: int


def build_byte_tokenizer(model_max_length: int = FIXTURE_MAX_MODEL_LEN) -> PreTrainedTokenizerFast:
    alphabet = pre_tokenizers.ByteLevel.alphabet()
    vocab = {character: index for index, character in enumerate(alphabet)}
    vocab["<unk>"] = len(vocab)
    tokenizer = Tokenizer(models.BPE(vocab=vocab, merges=[], unk_token="<unk>"))
    tokenizer.pre_tokenizer = pre_tokenizers.ByteLevel(add_prefix_space=False, use_regex=False)
    tokenizer.decoder = decoders.ByteLevel()

    return PreTrainedTokenizerFast(
        tokenizer_object=tokenizer,
        unk_token="<unk>",
        model_max_length=model_max_length,
    )


def build_fixture_model(
    directory: str | Path,
    *,
    model_id: str = FIXTURE_MODEL_ID,
    max_model_len: int = FIXTURE_MAX_MODEL_LEN,
) -> FixtureModel:
    """Write a deterministic tiny causal LM and byte-level tokenizer locally."""
    path = Path(directory)
    path.mkdir(parents=True, exist_ok=True)
    tokenizer = build_byte_tokenizer(max_model_len)
    tokenizer.save_pretrained(path)

    config = LlamaConfig(
        vocab_size=len(tokenizer),
        hidden_size=32,
        intermediate_size=64,
        num_hidden_layers=1,
        num_attention_heads=4,
        num_key_value_heads=2,
        max_position_embeddings=max_model_len,
        bos_token_id=None,
        eos_token_id=None,
        pad_token_id=None,
        tie_word_embeddings=False,
    )

    torch.manual_seed(1234)
    model = LlamaForCausalLM(config)
    model.save_pretrained(path, safe_serialization=True)

    return FixtureModel(path=path, model_id=model_id, max_model_len=max_model_len)


__all__ = [
    "FIXTURE_MAX_MODEL_LEN",
    "FIXTURE_MODEL_ID",
    "FixtureModel",
    "build_byte_tokenizer",
    "build_fixture_model",
]
