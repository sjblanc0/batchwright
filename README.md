# Batchwright

A single-node, multi-model inference server with YAML-defined model registries, per-request model routing, bounded admission, custom scheduling, streaming, cancellation, and observability. Model execution uses PyTorch and existing kernels; the serving path is the project.

**Status:** Phase 0 bootstrap implemented. Serving, model workers, benchmarks, demo, and integration tests are not implemented yet.

- [Design overview](docs/design.md)
- [Implementation plans](.plans/README.md)
- [Current status](.plans/STATUS.md)

## Intended shape

- **YAML:** server, worker, per-model admission, scheduler, and local model definitions
- **Rust:** HTTP/SSE API, model router, per-model admission/scheduling, worker supervision, metrics
- **Cap'n Proto:** versioned internal RPC schema and wire encoding over framed stdio
- **Python:** one worker per model; tokenization, sampling, KV-cache lifecycle, PyTorch execution
- **Per-request `model` field:** selects a loaded model without mutable global/session switch state
- **Serial baseline retained:** correctness oracle and benchmark comparison

## Development

Phase 0 provides the Rust binary, Python package, local tooling, and CI bootstrap:

```bash
make setup
make lint
make test
make ci
```

Cap'n Proto is a system prerequisite. Install it with your package manager, or pass the executable explicitly:

```bash
make CAPNP=/path/to/capnp setup
```

GitHub Actions runs `make setup` and `make ci` as the required `ci` check. CI is offline after dependency installation and uses no model downloads or GPU.

## Planned later phases

These commands are contracts for later phases and do not work yet:

```bash
make worker-smoke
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