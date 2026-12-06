# Phase 1: Cap'n Proto Worker and Reference Generation

## Objective

Define the internal RPC schema and implement the Python worker's framed Cap'n Proto protocol, one-model loading, sampling, incremental detokenization, and full-recompute generation. Prove correctness with generated fixtures and no network access.

## Read first

- `docs/design.md`, sections 3–6, 9, and 11
- `docs/images/request-lifecycle.svg`
- Phase 0 handoff in `.plans/STATUS.md`

Phase 0 must be complete. Run all phase commands inside `.devcontainer/docker.sh run`; CI runs them through `.devcontainer/docker.sh test`.

## Files to create or change

```text
.github/workflows/ci.yml
Cargo.toml
build.rs
pyproject.toml                         # torch, transformers, tokenizers, safetensors, pycapnp
Makefile                               # binding generation and worker-smoke
.gitignore                             # generated Python bindings
schema/batchwright.capnp
src/lib.rs
src/rpc.rs
tests/rpc.rs
python/batchwright_worker/__main__.py
python/batchwright_worker/rpc.py
python/batchwright_worker/runtime.py
python/batchwright_worker/tokenization.py
python/batchwright_worker/sampling.py
python/batchwright_worker/reference.py
python/batchwright_worker/hf.py
python/batchwright_worker/detokenizer.py
python/batchwright_worker/generated/   # generated, not edited or committed
python/tests/fixtures.py
python/tests/test_rpc.py
python/tests/test_sampling.py
python/tests/test_detokenizer.py
python/tests/test_reference.py
python/tests/test_worker_smoke.py
scripts/worker_smoke.py
```

## Implementation order

### 1. Cap'n Proto schema and generation

Create `schema/batchwright.capnp` with:

- A protocol version constant
- An envelope containing version, numeric request ID, sequence ID, model ID, and a union of all payloads
- Server payloads: `hello`, `generate`, `prefill`, `decode`, `cancel`, `shutdown`
- Worker payloads: `ready`, `token`, `finished`, `cancelled`, `error`, `bye`
- Explicit fields for model path/device/dtype/context/model ID in `hello`
- Explicit sequence sets in `decode`; no implicit “all cached sequences” command
- Bounded text/data fields by convention and validation, not just comments

Use `build.rs` with `capnpc` for Rust bindings. Generate Python bindings into `python/batchwright_worker/generated/` during `make setup`. Generated files are not hand-edited or committed.

`make lint` must fail if schema generation fails. Do not require the Cap'n Proto compiler at test runtime after setup has generated the bindings.

### 2. Framed RPC transport

Implement matching Rust and Python frame codecs:

```text
4-byte big-endian payload length || Cap'n Proto message
```

- Reject zero/oversized frames before allocation.
- Set Cap'n Proto nesting and traversal limits.
- stdout is binary RPC only; stderr is diagnostics.
- Keep frame I/O separate from message semantics so in-memory streams can test it.
- Reject unsupported protocol versions, unknown union variants, missing request IDs, and model-ID mismatches.
- Writes are serialized per worker; readers never mutate scheduler state directly.

Tests cover round trips, fragmented reads, coalesced frames, truncated frames, oversized lengths, unsupported versions, malformed payloads, and traversal/nesting limits.

### 3. One-model worker lifecycle

`python -m batchwright_worker serve` starts without loading a model and waits for `hello`.

- `hello` supplies the model path, public model ID, device, dtype, and context limit.
- Load exactly that model and reply `ready` with metadata only after the finite-logit self-check.
- Reject a second `hello` or any request whose model ID differs from the loaded model.
- `shutdown` releases model state, replies `bye`, and exits zero.
- A load failure returns a sanitized `error` and exits nonzero.
- The worker never parses YAML and never chooses a model path itself.

### 4. Typed runtime contract

Define immutable request/result/event types and a runtime interface equivalent to:

```text
metadata() -> model/protocol description
ready() -> bool
load(model_config) -> None
generate(request, cancel_check, emit) -> GenerationResult
close() -> None
```

A generation request contains request ID, model ID, prompt, max tokens, temperature, top-p, and optional seed. A result contains finish reason, prompt/completion token counts, and final text. Keep HTTP and Rust-specific concepts out of this module.

### 5. Tokenization and incremental detokenization

- Define tokenizer and detokenizer interfaces.
- Implement a byte-level fixture tokenizer with a 256-token vocabulary for offline tests.
- Implement a Hugging Face tokenizer adapter using only local files.
- Incremental detokenization must never require retracting already-emitted text.
- For tokenizers whose decoded prefix can change, hold back the unstable suffix or buffer text until finish. Token events may still stream.
- Flush remaining text at termination.
- Test ASCII, multibyte UTF-8 split across tokens, invalid byte sequences, special-token suppression, and a fake tokenizer that revises whitespace.

### 6. Sampling

- `temperature = 0`: greedy argmax.
- `temperature > 0`: temperature scaling followed by top-p filtering and sampling.
- Reject NaN/Inf logits and invalid temperature/top-p values.
- Use an explicit per-request `torch.Generator` when seeded. Never mutate global RNG for request sampling.
- Convert probabilities in float32 for numerical stability.
- Tests use fake logits to verify greedy choice, top-p support restriction, invalid inputs, and seeded repeatability. Do not assert that different seeds must always differ.

### 7. Reference generation

Implement deliberately simple full-recompute generation:

1. Encode the prompt and reject an empty or over-context input.
2. Run the model over the complete current sequence.
3. Select the next token from the final position's logits.
4. Emit token ID/text delta and append the token.
5. Stop on configured EOS or `max_tokens`.
6. Check cancellation before every model call.
7. Return `stop`, `length`, or `cancelled` explicitly.

No KV cache and no batching in this path. It is the correctness oracle for Phase 3.

### 8. Local Hugging Face loading

- Load tokenizer and causal LM only from the `hello`-provided local directory with `local_files_only=True`.
- Support explicit device and dtype configuration; CPU float32 must work for tests.
- Put the model in evaluation mode and disable gradient computation during generation.
- Read EOS/context configuration from the model and reject contradictory limits.
- Do not accept model paths or revisions through generation requests.
- Do not use arbitrary remote code options.

### 9. Fixture model and smoke

Create a tiny causal Transformer programmatically in `python/tests/fixtures.py` with deterministic weights and a byte tokenizer. It is for control flow and parity only. Do not commit generated weights or claim its output is meaningful language.

`scripts/worker_smoke.py` must:

1. Build the fixture in a temporary directory.
2. Start the real worker over framed stdio.
3. Send `hello` with model ID `fixture-model` and validate `ready` metadata.
4. Run one greedy generation and verify event ordering and terminal counts.
5. Send a request with the wrong model ID and verify rejection.
6. Start a longer generation, cancel it, and verify `cancelled` plus cleanup.
7. Shut down and verify `bye`.

## Test deliverables

- `tests/rpc.rs` using Rust libtest: framed message round trips, fragmented/coalesced reads, maximum frame enforcement, truncated frames, protocol-version rejection, model-ID mismatch, malformed Cap'n Proto messages, and traversal/nesting limits.
- `python/tests/test_rpc.py`, `test_sampling.py`, `test_detokenizer.py`, and `test_reference.py` using pytest: envelope validation, cancellation idempotency, terminal-event uniqueness, greedy/top-p behavior, seeded repeatability, split UTF-8, context limits, and EOS/length finishes.
- `scripts/worker_smoke.py` through `make worker-smoke`: real subprocess handshake, generated fixture model, model-ID mismatch rejection, greedy generation, cancellation, and clean shutdown.
- Every new protocol branch and lifecycle transition must have a negative or failure-path test, not only a success path.
- No test may download a model or require a GPU.

## CI deliverables

- Extend `make ci` with `worker-smoke`.
- Keep `.github/workflows/ci.yml` building the dev container and running `.devcontainer/docker.sh test`; no project toolchains are installed on the runner or host.
- Add new system libraries to `.devcontainer/Dockerfile`, Python packages to `pyproject.toml`, and Rust crates to `Cargo.toml`. Do not add host setup steps.
- Confirm pycapnp builds inside the image and that generated bindings are available before pytest. Never require CUDA or a real model.
- The phase is incomplete until the required GitHub Actions `ci` check passes, or the check is explicitly recorded as pending because no remote exists.

## Acceptance

```bash
make setup
make lint
make test
make worker-smoke
make ci
.venv/bin/python -m batchwright_worker --version
```

Tests must cover fragmented/coalesced/oversized RPC frames, protocol version mismatch, model-ID mismatch, terminal-event uniqueness, cancellation idempotency, sampling validation, split UTF-8, reference context limits, and EOS/length finishes.

Expected: all checks pass offline. `worker-smoke` prints a concise pass summary and no generated text is presented as a quality result. The required GitHub Actions `ci` check is green when a remote is available.

## Handoff

Record exact test summaries, `make ci` result, GitHub Actions status, Cap'n Proto version, fixture model configuration, and smoke output in `.plans/STATUS.md`. Note any Transformers-version-specific loading behavior.

## Done when

One worker can load one fixture model from a `hello` message, speak framed Cap'n Proto RPC over stdio, and produce reference greedy tokens reproducibly without HTTP, caching, YAML parsing, or network access. Its tests are part of the required CI check.