# Batchwright: Internal Project Overview

Planning details moved out of the public-facing [`docs/design.md`](../docs/design.md). This document covers repository layout, delivery order, risks, and success criteria for implementation work. The public design describes serving behavior and interfaces.

## Repository layout

```text
.devcontainer/
  Dockerfile                     # Rust, Python, Cap'n Proto, Node, build tools
  devcontainer.json              # VS Code Dev Containers configuration
  docker.sh                      # build, shell, and test entry points
.dockerignore
.github/
  workflows/
    ci.yml                       # Builds dev image and runs required checks
Cargo.toml
build.rs                         # Rust Cap'n Proto generation
rust-toolchain.toml
pyproject.toml
Makefile
README.md
batchwright.example.yaml
schema/
  batchwright.capnp
src/                             # Rust server
  main.rs
  config.rs
  registry.rs
  router.rs
  rpc.rs
  worker.rs
  admission.rs
  scheduler.rs
  api.rs
  metrics.rs
  error.rs
python/
  batchwright_worker/            # Python model worker and benchmark client
    __main__.py
    rpc.py
    runtime.py
    reference.py
    tokenization.py
    sampling.py
    bench.py
    generated/                   # Generated Cap'n Proto Python bindings; not edited
  tests/
tests/                           # Rust integration tests and fake workers
  fixtures/
  e2e/                           # Phase 7 black-box system suite
demo/                            # Static portfolio client and model selector
deploy/                          # YAML, reverse proxy, and service examples
docs/
  design.md                      # Public-facing design
  images/
.plans/                          # Internal implementation briefs and tracking
artifacts/                       # Local reports; ignored by git
```

## Delivery order

1. **Phase 0, Bootstrap:** reproducible dev container with Rust, Python, Cap'n Proto, Node, and build tools; GitHub Actions workflow that builds it; formatting/lint/test gates; and `make ci`.
2. **Phase 1, Worker reference:** Cap'n Proto RPC, one-model worker, fixtures, sampling, full-recompute generation, and worker tests in CI.
3. **Phase 2, Multi-model serial server:** YAML registry, routing, per-model admission/supervision, HTTP/SSE, metrics, and two-model smoke tests in CI.
4. **Phase 3, Batched runtime:** per-model KV caches, prefill/decode RPC, continuous schedulers, parity and isolation tests in CI.
5. **Phase 4, Benchmarks:** per-model and multi-model measurements, raw reports, serial-versus-batched comparison, and fixture-only benchmark checks in CI.
6. **Phase 5, Demo and deployment:** model selector, static UI, safe deployment example, Node demo tests, CORS tests, and demo checks in CI.
7. **Phase 6, Pre-integration audit:** coverage and CI audit, documentation, defect fixes, and regression tests.
8. **Phase 7, Integration testing:** black-box system suite against release-build artifacts, fault isolation, cleanup, and the final required CI check.

See [README.md](README.md) for phase dependencies and acceptance requirements.

The serial path is never deleted. It remains the reference for debugging and the baseline for measurements.

## Principal risks

| Risk | Control |
|---|---|
| YAML implies universal model compatibility | Document the worker's supported-model contract and validate real artifacts |
| Dev-container image drifts or fails to build | Keep all system dependencies in `.devcontainer/Dockerfile`; CI builds the image and runs the suite inside it |
| Project dependencies leak onto the host | Do not install toolchains on the host; use `.devcontainer/docker.sh build`, `run`, and `test` |
| Cap'n Proto toolchain complicates setup | Install pinned distro packages in the image; keep generated code out of source control |
| RPC framing/allocation becomes a memory DoS | Bound frame size and traversal/nesting before allocation/parsing |
| Requests reach the wrong model | Required model ID, immutable registry, worker-side model validation, two-worker routing tests |
| One model's failure affects others | One worker/queue/scheduler per model; isolate failure propagation |
| Multiple models exhaust GPU memory | Explicit device/limits, startup failure per model, no automatic overcommit claims |
| Batching changes output | Seeded per-request sampling and serial/batched parity tests |
| KV state leaks between requests | Explicit sequence sets, lifecycle tests, cancellation/isolation tests |
| Queueing creates unbounded latency | Per-model bounded admission, deadlines, bounded client buffers |
| Fixture results are mistaken for measurements | `fixture: true`, separate artifact directories, Phase 6 audit |
| Tests pass locally but not as checks | Required GitHub Actions `ci` job, per-phase test deliverables, no skipped required tests |
| Integration tests target the wrong server | Phase 7 harness starts its own release-build process on an allocated port and cleans it up |
| Scope expands into a general platform | Enforce non-goals; one node, explicit model registry, no dynamic control plane |

## Definition of success

Batchwright is successful when a fresh checkout can build the dev container with only Docker on the host and run offline unit, contract, smoke, and integration tests inside it through the required GitHub Actions `ci` check. The Phase 7 suite must serve at least two generated fixture models through the real API, route and isolate them correctly, stream and cancel requests, survive one worker's failure without affecting the other, demonstrate serial/batched parity, clean up every process and port, and produce reproducible per-model benchmark reports on explicitly configured hardware. The public demo must show measured behavior and limitations rather than synthetic performance numbers.