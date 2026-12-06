# Phase 3: Per-Model Cached and Batched Runtime

## Objective

Add real KV-cached generation and iteration-level continuous batching independently for each configured model. Preserve serial mode and prove cached/reference and serial/batched parity. Batched decode must perform actual same-model batched tensor execution; never mix models in a batch.

## Read first

- `docs/design.md`, sections 3–7 and 9–11
- `docs/images/scheduler-iterations.svg`
- Phase 2 handoff in `.plans/STATUS.md`

Phase 2 must be complete. Run all phase commands inside `.devcontainer/docker.sh run`; CI runs them through `.devcontainer/docker.sh test`.

## Files to create or change

```text
.github/workflows/ci.yml
Makefile                               # batch-smoke
src/config.rs
src/rpc.rs
src/scheduler.rs
src/worker.rs
src/metrics.rs
schema/batchwright.capnp
tests/batched_scheduler.rs
tests/batch_smoke.rs
python/batchwright_worker/cache.py
python/batchwright_worker/batched.py
python/batchwright_worker/reference.py
python/batchwright_worker/hf.py
python/batchwright_worker/runtime.py
python/batchwright_worker/rpc.py
python/batchwright_worker/__main__.py
python/tests/test_cache.py
python/tests/test_batched_runtime.py
python/tests/test_parity.py
scripts/batch_smoke.py
```

## Implementation order

### 1. Cached serial runtime

- Add a per-sequence cache object containing model KV state, current position, generated token IDs, sampling generator, and detokenizer state.
- Prefill the prompt once, then process only the newest token on each decode.
- Keep cache layout/version-specific Transformers handling isolated in `hf.py`.
- Enforce the selected model's context limit before every prefill/decode.
- Provide explicit `free(sequence_id)` and `reset()`; both must be idempotent.
- Change server serial mode to use cached generation. Keep `reference.py` unchanged as the full-recompute test oracle.
- A worker still owns exactly one model; cache state is never shared across worker processes.

### 2. Reference/cached parity

On the generated tiny model and CPU:

- Greedy token IDs match exactly for short and multi-step generations.
- Compared logits satisfy `torch.allclose` with a documented tight tolerance.
- Test prompt lengths around cache boundaries and the context-limit error.
- Test EOS and output-length termination.
- Cache state is empty after completion, cancellation, and reset.

Do not use this fixture to claim language quality or performance.

### 3. Batched worker RPC

Extend the Cap'n Proto schema and regenerate bindings for `prefill` and `decode`.

- Every payload carries the loaded model ID; the worker rejects mismatches.
- `prefill` creates one or more sequence IDs and returns their first token events.
- `decode` names the exact non-empty set of sequence IDs participating in that iteration.
- The worker rejects unknown, duplicate, freed, or unprefilled IDs.
- A decode result contains one event per sequence that produced a token, plus terminal events where applicable.
- `cancel` removes the named sequence and acknowledges even if it was already terminal.
- No implicit “decode everything currently cached” behavior.
- Frame/traversal limits remain enforced after adding the new payloads.

### 4. Actual same-model batched decode

For each decode iteration within one worker:

1. Gather the selected per-sequence caches.
2. Stack/pad K and V tensors into a real batch dimension.
3. Build the attention mask and explicit position IDs from each sequence's true length.
4. Run one model forward for the batch.
5. Sample each row with that request's own generator.
6. Split the updated caches back into per-sequence state and remove padding.
7. Emit events in request-ID order, independent of hash-map iteration order.

V0 may use simple contiguous tensors and compaction copies. Document that this is not PagedAttention and does not eliminate fragmentation. Keep all version-specific cache tuple/tensor conversion in one module.

Prefill may process prompts individually under the configured token budget. Do not describe that portion as batched prefill. Never combine sequences from different model workers into a batch.

### 5. Per-model batched schedulers

Enable `scheduler.mode = "batched"` with `max_active_sequences > 1` for any registry entry.

Each model's scheduler independently:

1. Observes disconnects, queue deadlines, and cancellation.
2. Retires terminal sequences and releases their admission/stream state.
3. Admits waiting requests while that model's sequence and token budgets permit.
4. Sends prefill for newly admitted work within that model's prefill-token budget.
5. Sends one decode command naming exactly the selected active sequences for that model.
6. Publishes token events before the next iteration.
7. Enforces bounded per-client buffers; cancels clients that remain blocked past their deadline.

Use FIFO admission per model. Do not add priority scheduling, cross-model batching, or prefix caching.

### 6. Sampling parity and isolation

- Greedy serial and batched token IDs match exactly on the CPU fixture.
- Seeded sampling uses independent per-request generators; test repeatability with a fake logits provider.
- If real-model sampled outputs can diverge from batched floating-point reduction order, document it rather than weakening greedy parity.
- Test staggered admission, one sequence finishing while others continue, cancellation during prefill/decode, and a new sequence reusing capacity after cleanup.
- Assert no token or KV state crosses request boundaries.
- Run two models concurrently and assert no request, sequence, cache, or metric crosses model boundaries.
- Assert each model's active sequence count never exceeds its own configuration.

### 7. Metrics and smoke

Add per-model prefill/decode iteration duration, scheduler batch size, prefill-token count, active sequences, and cancellation counters.

`make batch-smoke` runs the real Rust server and two real Python workers with generated fixtures and verifies:

1. Serial and batched greedy token IDs match for the same model/prompts.
2. At least three sequences overlap in the batched model.
3. One sequence finishes while another continues.
4. One client cancels while another receives its expected remaining tokens.
5. A later request succeeds, proving capacity was released.
6. The second model serves concurrently with independent output and limits.
7. Killing one worker does not interrupt the other model's active stream.

## Test deliverables

- `python/tests/test_cache.py`: prefill/decode position handling, context limits, idempotent free/reset, EOS/length cleanup, and no retained state after terminal outcomes.
- `python/tests/test_batched_runtime.py`: explicit sequence membership, unknown/duplicate/freed IDs, real batched decode, padding/compaction, per-request sampling generators, and cross-request isolation.
- `python/tests/test_parity.py`: exact greedy token parity for reference/cached and serial/batched paths, plus documented logit tolerance.
- `tests/batched_scheduler.rs`: per-model budgets, staggered admission, finish/cancel retirement, capacity reuse, event ordering, and two-model independence.
- `tests/batch_smoke.rs` through `make batch-smoke`: real server and real workers, overlapping sequences, cancellation, capacity reuse, and one worker failure not interrupting the other model.
- Greedy parity must compare token IDs/text, not tensor shapes. Fixture output is control-flow evidence, not language quality.
- `make batch-smoke` is part of the deliverable and must be wired into `make ci`.

## CI deliverables

- Extend `make ci` with `batch-smoke`.
- Keep the required GitHub Actions `ci` job running the CPU-only fixture suite. Do not require CUDA or downloaded weights.
- Ensure process cleanup in the CI container after failures so orphan workers cannot make later checks pass or hang.
- The required `ci` check must pass before the phase is complete, or be recorded as pending with a reason.

## Acceptance

```bash
make lint
make test
make worker-smoke
make serve-smoke
make batch-smoke
make ci
```

Expected: all offline checks pass. The parity tests compare token IDs/text, not just tensor shapes. No test claims a speedup.

## Handoff

Record exact parity results, cache tolerance, test summaries, `make ci` result, GitHub Actions status, and smoke output in `.plans/STATUS.md`. Note the installed Transformers cache format and any model-family limitation.

## Done when

Each configured model supports bounded continuous batching with real same-model batched decode, exact greedy fixture parity against serial/reference paths, explicit sequence membership, tested cleanup, and independent multi-model operation. Its tests are part of the required CI check.