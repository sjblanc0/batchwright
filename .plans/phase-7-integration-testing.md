# Phase 7: Full-System Integration Testing

## Objective

Build and run a black-box integration suite against release-build artifacts: the Rust server, YAML registry, Cap'n Proto RPC, real Python workers, and generated fixture models. Verify multi-model routing, streaming, cancellation, queue isolation, worker failure isolation, serial/batched parity, metrics, benchmark artifacts, and cleanup.

This is the final required CI gate. Fix integration defects with regression tests at the owning layer. Do not add serving features.

## Read first

- `docs/design.md`
- `.plans/README.md`
- `.plans/STATUS.md`
- `.plans/phase-6-pre-integration-audit.md`
- `.devcontainer/Dockerfile`
- `.github/workflows/ci.yml`

Phases 0 through 6 must be complete.

## Files to create or change

```text
.devcontainer/Dockerfile               # only if e2e needs a new system package
.github/workflows/ci.yml
Makefile                               # e2e, e2e-chaos, make ci
pyproject.toml                         # pytest markers/configuration only if needed
tests/e2e/conftest.py
tests/e2e/helpers.py
tests/e2e/test_startup_registry.py
tests/e2e/test_routing_streaming.py
tests/e2e/test_serial_batched_parity.py
tests/e2e/test_cancellation_queue.py
tests/e2e/test_failure_isolation.py
tests/e2e/test_benchmark_metrics.py
tests/e2e/test_shutdown_cleanup.py
tests/e2e/fixtures/fake_e2e_worker.py
scripts/build_e2e_fixtures.py
docs/release-checklist.md
README.md
.plans/STATUS.md
# Defect fixes and regression tests elsewhere
```

## Test framework

- Rust unit and contract tests remain on built-in libtest through `cargo test`.
- Phase 7 uses pytest with HTTPX and subprocess orchestration for black-box system tests.
- The suite must not import Rust internals or call private modules. It may import only Python fixture-build helpers used to create test artifacts.
- Node built-in tests and Rust CORS tests from Phase 5 remain separate. Phase 7 does not replace them.
- Do not add another unit-test framework. Reuse pytest, HTTPX, PyYAML, and standard library process management.

## Harness requirements

Build a reusable harness in `tests/e2e/conftest.py` and `tests/e2e/helpers.py`:

1. Build the release binary once per session with `cargo build --release`.
2. Generate temporary Hugging Face-compatible fixture models and YAML at runtime. Do not commit weights.
3. Generate at least:
   - Two different fixture models for routing and isolation.
   - Serial and batched copies of one fixture model for parity.
4. Start the server on an allocated free port with a temporary working directory.
5. Poll readiness with a bounded timeout. Do not use fixed sleeps as the readiness mechanism.
6. Capture server, worker stdout/stderr, metrics, and pytest output under a per-test temporary directory.
7. On failure, attach relevant logs and HTTP responses to the pytest report.
8. Tear down process groups, workers, ports, and temporary directories in a `finally` block.
9. Fail the suite if a child process survives teardown or a port remains bound.
10. Keep every test offline and CPU-only. No model downloads, GPU, external APIs, or secrets.

## `make e2e` scenarios

1. Start a two-model YAML registry and verify `/healthz`, aggregate `/readyz`, per-model readiness, and `/v1/models`.
2. Reject invalid YAML before binding the public listener: duplicate model IDs, duplicate keys, unknown fields, invalid IDs, missing paths, and invalid scheduler limits.
3. Require `model` on completion requests. Verify missing model, unknown model, and a known-but-not-ready model error codes.
4. Route non-streaming and SSE requests to the selected model. Verify the response identifies the selected model and that switching models on the next request works without global state.
5. Run identical greedy prompts through serial and batched fixture models with identical weights. Compare exact output token IDs/text through the public API.
6. Run concurrent streams on different models. Verify responses, sequence IDs, cancellation, and completion events do not cross models.
7. Disconnect a streaming client, verify cancellation is observed, then verify capacity is reusable and metrics return to zero active sequences.
8. Fill one model's bounded queue while the other model continues to accept, stream, and complete work.
9. Verify metrics use only configured model IDs as the bounded model dimension and never contain prompt/completion content or paths.
10. Run the benchmark CLI against the fixture server with `--fixture`; validate `fixture: true`, per-model records, and refusal to present a performance claim.
11. Send SIGTERM during active streams. Verify active requests terminate cleanly, workers exit within the grace period, and no orphan process remains.
12. Start the same configuration again after shutdown to verify ports and temporary files were released.

## `make e2e-chaos` scenarios

1. Kill one model's worker during an active stream. Verify only that model fails and becomes unready; the other model's active stream completes.
2. Configure one fake worker to fail startup while the other model is ready. Verify partial readiness and correct per-model error behavior.
3. Use a scripted worker to send a malformed Cap'n Proto message and an oversized frame. Verify only that model becomes unavailable and the server remains responsive.
4. Saturate one model's queue, cancel waiting clients, and verify bounded admission, no slot leak, and recovery.
5. Kill a worker during prefill and during decode. Verify one terminal outcome per request and no stuck active sequence.
6. Shut down while a worker is blocked or unresponsive. Verify bounded shutdown, process-group cleanup, and no hanging test.
7. Repeat a short kill/cancel/restart cycle to catch leaked file descriptors, threads, ports, or child processes.

## Real-model gate

Real-model validation is opt-in and never part of CI:

- `BATCHWRIGHT_E2E_REAL_YAML=/path/to/real.yaml make e2e-real` inside a GPU-capable dev-container run.
- The YAML must point only to local model directories.
- Validate direct Transformers greedy output against Batchwright for each supported model family.
- Run one serial/batched comparison per model and one multi-model contention run.
- Record model revisions, hardware, dtype, configuration, and raw reports.
- If no local models or suitable hardware are supplied, record `not run: no local models or hardware supplied`. Do not claim real-model validation or performance.

## Test deliverables

- The complete pytest suite under `tests/e2e/` covering the scenarios above.
- A reusable harness that starts release-build artifacts and cleans up every process and port.
- Generated-only fixtures checked into the harness source, not binary weights.
- A failing test for every integration defect found and fixed in this phase.
- Exact commands and outcomes for `make e2e` and `make e2e-chaos`.
- No test may pass because it connected to an already-running developer server. The harness must start its own process on an allocated port.

## CI deliverables

- Add `make e2e` and `make e2e-chaos` to `make ci`.
- `.github/workflows/ci.yml` builds the dev container and runs `.devcontainer/docker.sh test`, which executes `make setup` and `make ci` inside the image. The e2e harness starts server and worker processes inside that container.
- Upload pytest JUnit output plus server/worker logs from the mounted workspace on failure.
- Keep CI CPU-only, offline after image and dependency installation, and free of real model downloads.
- Do not install project toolchains on the runner. Add new system packages to `.devcontainer/Dockerfile`.
- Confirm `.devcontainer/docker.sh test` and the required GitHub Actions `ci` check are green.
- If runtime requires separate `e2e` and `e2e-chaos` checks, they must still run inside the same dev-container image and be marked required.
- A pending CI check is not a pass. Record it with the external reason.

## Acceptance

Build the dev container and run the full suite inside it:

```bash
.devcontainer/docker.sh build
.devcontainer/docker.sh test
```

For targeted diagnostics, use `.devcontainer/docker.sh run` and run the individual commands inside the container:

```bash
make setup
make lint
make test
make worker-smoke
make serve-smoke
make batch-smoke
make bench-smoke
make demo-check
make e2e
make e2e-chaos
make ci
cargo build --release
```

Documentation links and SVG XML validation must pass. The Phase 7 integration suite must start from release artifacts and generated fixtures, not in-process mocks.

Expected:

- All tests pass and produce no orphan workers or bound ports.
- The required GitHub Actions `ci` check is green when a remote is available.
- Real-model validation is either executed with recorded local models/hardware or explicitly marked not run.
- No unsupported quality, speed, compatibility, or production-readiness claim remains.

## Handoff

Update `.plans/STATUS.md` and `docs/release-checklist.md` with the dev-container build result, exact commands, test counts, durations, CI status, artifact paths, and any remaining limitations. Link the GitHub Actions run if available. Do not overwrite earlier failure records.

## Done when

The dev container builds with only Docker on the host, and the final required CI check proves the assembled system through public interfaces: multi-model YAML routing, Cap'n Proto worker communication, serial/batched parity, streaming, cancellation, queue and failure isolation, shutdown cleanup, metrics, and fixture benchmark behavior. The repository is ready for release with explicit real-model and performance limitations.