# Phase 4: Multi-Model Benchmark Harness and Real Reports

## Objective

Measure serving behavior through the public HTTP/SSE API. Produce raw, reproducible per-model and multi-model reports for serial and batched modes without putting synthetic fixture numbers in the portfolio.

## Read first

- `docs/design.md`, sections 8–11
- `.plans/project-overview.md`, Delivery order and Definition of success
- Phase 3 handoff in `.plans/STATUS.md`

Phase 3 must be complete. Run all phase commands inside `.devcontainer/docker.sh run`; CI runs them through `.devcontainer/docker.sh test`.

## Files to create or change

```text
.github/workflows/ci.yml
pyproject.toml                         # httpx, PyYAML, batchwright-bench entry point
Makefile                               # bench-smoke
python/batchwright_worker/bench.py
python/batchwright_worker/bench_report.py
python/tests/test_bench_timing.py
python/tests/test_bench_report.py
python/tests/test_bench_sse.py
python/tests/test_bench_workload.py
scripts/bench_smoke.py
benchmarks/fixture-workload.yaml
benchmarks/example-workload.yaml
benchmarks/multi-model-workload.yaml
docs/benchmarking.md
```

## Implementation order

### 1. YAML workloads and benchmark CLI

Add a `batchwright-bench` console entry point with `run`, `run-multi`, and `compare` subcommands.

`run` targets one model and requires `--model`:

```text
--base-url
--model
--workload
--output
--requests
--warmup
--concurrency
--arrival-rate
--max-tokens
--seed
--fixture
--timeout
```

`run-multi` reads a YAML workload whose entries name a model per request. It runs the configured arrival schedule and reports both per-model and aggregate host results. It must not silently substitute a default model.

Workload rules:

- YAML is bounded in size and rejects unknown fields, duplicate IDs, invalid model IDs, and invalid limits.
- Each request has a stable workload ID, model ID, prompt source, and output limit.
- Reports use workload IDs and content hashes, not prompt/completion text.
- A run fails if the server does not list the requested model or reports a different model identity/config from the one requested.

### 2. HTTP/SSE measurement

- Use async HTTPX and the same public completion/SSE API as other clients.
- Support closed-loop concurrency and fixed-rate open-loop arrival modes.
- Record scheduled send time separately from actual send time; do not hide client-side queueing.
- Use a monotonic clock for all latency calculations.
- Parse SSE incrementally across fragmented network chunks and record the first text delta and every subsequent delta.
- Record selected model, request status, stable error code, prompt/completion token counts, finish reason, and timing events.
- Do not put prompt text or completion text in normal reports.
- Multi-model runs preserve per-request model identity and per-model summaries; aggregate throughput is reported separately.

### 3. Timing and summaries

Implement and unit-test:

- Queue/client delay: scheduled send to actual send.
- TTFT: actual send to first text delta.
- Inter-token latency: successive text deltas for one request.
- End-to-end latency: actual send to terminal event.
- Output-token throughput with cancelled/failed requests reported separately.
- p50, p95, p99, mean, min, and max using one documented percentile method.
- Offered load versus admitted/completed throughput.
- Per-model and aggregate multi-model summaries without averaging away one model's failures.

Tests use synthetic timestamps to verify calculations. These are unit-test inputs, not benchmark results.

### 4. Report schema

Write JSON containing:

- `fixture: true|false`
- Batchwright version and report schema version
- Timestamp and command-line arguments with secrets removed
- Server URL host only; no credentials or query tokens
- Requested model ID(s), revision/digest if available, dtype, device, and effective per-model scheduler config
- Hardware/OS information that can be collected reliably
- Workload definition/hash, warmup count, request count, arrival mode, and seed
- Raw per-request model/timing/outcome records
- Per-model aggregate summaries and, for multi-model runs, aggregate host summaries
- Error counts by model and stable code

Write a Markdown summary beside the JSON. Missing metadata is `null` or `"unknown"`, never guessed.

`compare` accepts two reports and refuses a direct comparison unless model ID, model revision, workload, request count, and output-token settings match. It prints measured deltas and report paths; it does not declare a universal winner.

### 5. Workloads

- `fixture-workload.yaml`: tiny prompts/output limits for schema and control-flow tests only.
- `example-workload.yaml`: a documented starting point for one explicit real model.
- `multi-model-workload.yaml`: requests distributed across at least two configured model IDs with a fixed arrival seed.
- Include staggered arrivals and at least one cancellation scenario in integration tests, but keep the primary throughput report free of intentional cancellations.

### 6. Smoke and real-run documentation

`make bench-smoke` starts the two-model fixture server, runs single-model and multi-model warmup/measured requests, writes under `artifacts/benchmarks/fixture/`, validates report schemas, and marks reports `fixture: true`.

`docs/benchmarking.md` must explain:

1. How to configure and start serial and batched real-model servers with YAML.
2. How to run one model and how to run a multi-model workload.
3. How to compare reports for the same model.
4. Why fixture numbers cannot support performance claims.
5. How warmup, synchronization, client overhead, output length, model contention, and offered load affect interpretation.
6. Why aggregate multi-model throughput does not replace per-model latency/fairness results.
7. Where raw reports live and how to cite hardware/model revisions.

## Test deliverables

- `python/tests/test_bench_timing.py`: synthetic timestamp fixtures for client delay, TTFT, inter-token latency, end-to-end latency, percentiles, and throughput accounting.
- `python/tests/test_bench_sse.py`: fragmented SSE, multi-event chunks, missing terminal events, malformed data, and disconnect handling.
- `python/tests/test_bench_workload.py`: YAML workload validation, unknown fields, duplicate IDs, model routing, and limits.
- `python/tests/test_bench_report.py`: schema, `fixture: true`, per-model records, aggregate separation, secret redaction, and refusal to compare mismatched reports.
- `scripts/bench_smoke.py` through `make bench-smoke`: real fixture server, warmup and measured requests, report schema validation, and explicit fixture labeling.
- Tests use synthetic timestamps only to validate calculations. They are not benchmark results.

## CI deliverables

- Extend `make ci` with `bench-smoke`.
- Add the workflow step that uploads fixture reports, pytest output, and server logs from the mounted workspace on failure.
- Keep benchmarks bounded and fixture-only in CI. CI must never present a fixture number as a performance result.
- The required GitHub Actions `ci` check must pass, or be recorded as pending with a reason.

## Acceptance

```bash
make lint
make test
make bench-smoke
make ci
```

Tests must cover YAML workload validation, model routing in reports, SSE fragmentation, terminal events without text, cancelled requests, failed requests, percentile calculations, per-model summaries, and mismatched report comparison.

Expected: fixture reports are clearly marked and no command prints a speedup or portfolio performance claim.

## Handoff

Record exact test/smoke summaries, `make ci` result, GitHub Actions status, and fixture report paths in `.plans/STATUS.md`. Real benchmark results remain unmeasured unless the user explicitly supplies models and runs them.

## Done when

The public API can produce raw per-model and multi-model reports with tested timing semantics, and the project can distinguish measured results from fixture validation. Benchmark smoke and report tests are part of the required CI check.