# Phase 2: YAML Registry and Multi-Model Serial Server

## Objective

Expose multiple isolated workers through the real Rust HTTP/SSE server. Implement YAML configuration, an immutable model registry, per-request model routing, per-model bounded admission and serial scheduling, independent readiness/failure, and metrics. Use scripted fake workers; do not require real models.

## Read first

- `docs/design.md`, sections 3–11
- `docs/images/system-overview.svg`
- `docs/images/request-lifecycle.svg`
- Phase 1 handoff in `.plans/STATUS.md`

Phase 1 must be complete. Run all phase commands inside `.devcontainer/docker.sh run`; CI runs them through `.devcontainer/docker.sh test`.

## Files to create or change

```text
.github/workflows/ci.yml
Cargo.toml
Makefile                               # serve-smoke
src/main.rs
src/lib.rs
src/config.rs
src/registry.rs
src/router.rs
src/rpc.rs
src/worker.rs
src/admission.rs
src/scheduler.rs
src/api.rs
src/metrics.rs
src/error.rs
tests/cli.rs
tests/config.rs
tests/registry.rs
tests/router.rs
tests/admission.rs
tests/worker_supervisor.rs
tests/integration_api.rs
tests/serve_smoke.rs
tests/fixtures/fake_worker.py
examples/fixture.yaml
```

## Implementation order

### 1. YAML configuration

Add:

```text
batchwright serve --config /path/to/batchwright.yaml
```

Use a maintained serde-compatible YAML crate, selected and pinned in `Cargo.toml`; record the choice in the handoff. Deserialize into typed structs with unknown fields denied.

- Enforce a configuration file size limit before parsing.
- Reject duplicate mapping keys/fields, duplicate model IDs, empty model lists, invalid model-ID syntax, missing paths, invalid devices/dtypes, and inconsistent limits.
- Resolve relative model paths against the YAML file's directory and canonicalize them.
- Execute `worker.command` directly as an argument vector, never through a shell.
- Validate `worker.max_rpc_frame_bytes` and all per-model admission/scheduler values.
- Phase 2 accepts only `scheduler.mode = "serial"` and `max_active_sequences = 1`; reject batched config until Phase 3.
- Build an immutable `ModelRegistry` keyed by model ID. No runtime mutation or public load/unload operation.

`examples/fixture.yaml` defines at least two models with different IDs and limits.

### 2. Router

Implement a small router over the immutable registry:

```text
route(model_id) -> ReadyModel | UnknownModel | ModelNotReady
```

- Unknown IDs return `404 model_not_found`.
- Known but unready IDs return `503 model_not_ready`.
- Ready IDs return that model's queue sender, readiness watch, and public metadata.
- The router never selects a default model and never mutates a “current model.”
- Unit-test exact IDs, duplicate rejection, unknown IDs, and readiness transitions.

### 3. Per-model worker supervisors

Create one supervisor per registry entry. Each uses `tokio::process::Command` with piped stdin/stdout/stderr and `kill_on_drop`.

- Spawn the configured worker command and send `hello` with that model's path, public ID, device, dtype, and context limit.
- Enforce the model's startup deadline.
- Keep stdout binary RPC-only; forward bounded stderr diagnostics.
- Correlate responses by worker-local request ID through a per-worker pending map. Do not hold a mutex across `.await`.
- Expose per-model readiness through watch channels.
- Serialize writes to each worker's stdin through one task per worker.
- On worker exit or RPC violation: fail only that model's pending requests, mark only that model unready, and leave other workers running.
- On shutdown: stop all admission, cancel active work, send `shutdown` to every worker, wait for a bounded grace period, then kill remaining children.

The fake worker must support delayed readiness, delayed tokens, malformed frames, and unexpected exit selected by test-only arguments or model ID.

### 4. Per-model bounded admission and serial scheduling

Instantiate independent admission and scheduler state for every model.

- Account for active and waiting requests per model.
- Reject immediately when that model's waiter bound is full.
- Give each waiter a queue deadline.
- Run at most one active generation per serial model.
- Receive admitted work in per-model FIFO order.
- Send `generate` to the selected worker and forward token events to the request's bounded stream channel.
- Emit exactly one terminal result.
- Observe client receiver closure and send idempotent `cancel` to the bound worker.
- Remove all request state after finish, cancel, timeout, or failure.
- A full/blocked model must not prevent another model from accepting or completing work.

### 5. HTTP/SSE API

Implement:

```text
GET  /healthz
GET  /readyz[?model=<id>]
GET  /v1/models
POST /v1/completions
GET  /metrics
```

- Generate public `req_...` IDs in the server and map them to worker-local numeric IDs.
- Require `model` on every completion; reject unknown fields and invalid sampling/limits before admission.
- `/v1/models` lists configured ID, readiness, max context, and scheduler mode without paths or command lines.
- `/readyz` succeeds when at least one model is ready and reports every model. `?model=` reports one model and returns `404` for unknown IDs.
- Return `404 model_not_found`, `503 model_not_ready`, `429 queue_full`, and `504 queue_timeout` as documented.
- Non-streaming responses include the selected model, finish reason, and usage.
- Streaming responses use SSE with monotonically numbered deltas and a terminal usage/finish event followed by `[DONE]`.
- A client disconnect must not leave a worker generation running.
- Error responses never include tracebacks, prompt text, generated text, model paths, or worker commands.

### 6. Metrics

Use the `metrics` ecosystem with a Prometheus exporter or an equivalently testable registry.

- Add request outcome counters, stable error counters, prompt/completion token counters, queue wait, TTFT, request duration, active requests, waiting requests, and worker readiness.
- Include configured `model` as a bounded label on per-model metrics.
- Never use request ID, prompt, completion, model path, worker command, or arbitrary exception text as a label.
- Unit-test metric names and label sets; do not assert on a full rendered metrics page.

### 7. Two-model smoke fixture

`make serve-smoke` starts the real Rust server with two fake workers and verifies:

1. `/healthz` before either worker is ready.
2. Independent `/readyz` transitions and `/v1/models` output.
3. One non-streaming completion per model, with output identifying the selected fake model.
4. One SSE completion per model with ordered deltas and `[DONE]`.
5. Unknown model and missing model rejection.
6. Queue-full behavior on one model while the other still completes a request.
7. One fake worker crash: only its model becomes unready and fails active work.
8. Clean shutdown of the remaining worker.

## Test deliverables

- `tests/config.rs`, `tests/registry.rs`, and `tests/router.rs` using Rust libtest: YAML limits, duplicate/unknown fields, duplicate model IDs, invalid IDs, relative paths, immutable lookup, unknown model, and readiness transitions.
- `tests/admission.rs`: per-model capacity boundaries, queue timeout, drop cleanup, and concurrent acquisition.
- `tests/worker_supervisor.rs`: startup timeout, pending-request correlation, malformed frames, crash isolation, and graceful shutdown with two workers.
- `tests/integration_api.rs` and `tests/serve_smoke.rs`: missing/unknown model, routing, per-model queue isolation, SSE, cancellation, readiness, metrics labels, and log privacy through the real server.
- Two fake-worker processes are mandatory; one-worker tests do not prove multi-model routing or failure isolation.
- `make serve-smoke` is part of the deliverable and must be wired into `make ci`.

## CI deliverables

- Extend `make ci` with `serve-smoke`.
- Keep the GitHub Actions `ci` job running the full Rust and Python suites plus the new smoke target.
- If the two-worker test requires a new process or port facility, update the dev-container test command and cleanup logic rather than skipping the test in CI.
- The required `ci` check must pass before the phase is considered complete. Record a pending check and reason when no remote exists.

## Acceptance

```bash
make lint
make test
make serve-smoke
make ci
```

Integration tests must also cover YAML duplicate keys/fields, unknown fields, duplicate model IDs, invalid model-ID syntax, relative path resolution, malformed JSON, unknown completion fields, invalid sampling, excessive output, per-model queue timeout, client disconnect cancellation, malformed worker frames, and absence of prompt content in captured logs.

Expected: all checks pass without a model download or GPU.

## Handoff

Record exact test summaries, `make ci` result, GitHub Actions status, YAML crate choice/version, and smoke output in `.plans/STATUS.md`. Document any deviation in routing, readiness, or HTTP status mapping.

## Done when

The real Rust server can load a YAML registry, supervise one serial worker per model, route every request by `model`, isolate queues/readiness/failures, and stream/cancel generations without cross-model interference. Its tests are part of the required CI check.