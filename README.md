# Batchwright

A single-node, multi-model inference server with YAML-defined model registries, per-request model routing, bounded admission, custom scheduling, streaming, cancellation, and observability. Model execution uses PyTorch and existing kernels; the serving path is the project.

**Status:** Phase 0 bootstrap and Phase 1 reference worker implemented. HTTP serving, batching, benchmarks, demo, and integration tests are not implemented yet.

- [Design overview](docs/design.md)

## Intended shape

- **YAML:** server, worker, per-model admission, scheduler, and local model definitions
- **Rust:** HTTP/SSE API, model router, per-model admission/scheduling, worker supervision, metrics
- **Cap'n Proto:** versioned internal RPC schema and wire encoding over framed stdio
- **Python:** one worker per model; tokenization, sampling, KV-cache lifecycle, PyTorch execution
- **Per-request `model` field:** selects a loaded model without mutable global/session switch state
- **Serial baseline retained:** correctness oracle and benchmark comparison

## Development

All project toolchains and dependencies live in the dev container: Rust, Python, Cap'n Proto, Node, and build tools. The host only needs Docker, plus VS Code with the Dev Containers extension if you want editor integration.

```bash
.devcontainer/docker.sh build
.devcontainer/docker.sh run
.devcontainer/docker.sh test
```

`run` opens a shell in the mounted workspace. `test` runs `make setup` and `make ci` inside the container. With VS Code, use **Dev Containers: Reopen in Container**; `postCreateCommand` runs `make setup`.

Inside the container:

```bash
make setup
make lint
make test
make worker-smoke
make ci
```

Do not install project toolchains on the host. GitHub Actions builds the same dev-container image and runs separate named checks: `formatting`, `lint`, `unit-tests`, `worker-smoke`, later phase-specific smoke checks, and `integration-tests`. CI remains offline after dependency installation and uses no model downloads or GPU.

`make worker-smoke` builds a tiny local Hugging Face fixture model and exercises the real worker over framed Cap'n Proto RPC.

## Planned later phases

These commands are contracts for later phases and do not work yet:

```bash
make serve-smoke
make batch-smoke
make bench-smoke
make demo-check
make e2e
make e2e-chaos
```

Real-model serving and benchmarks will require explicitly configured local models and suitable hardware.

## Documentation

- [System overview](docs/images/system-overview.svg)
- [Request lifecycle](docs/images/request-lifecycle.svg)
- [Per-model scheduler iterations](docs/images/scheduler-iterations.svg)