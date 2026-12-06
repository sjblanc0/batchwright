# Batchwright

A single-node, multi-model inference server with YAML-defined model registries, per-request model routing, bounded admission, custom scheduling, streaming, cancellation, and observability. Model execution uses PyTorch and existing kernels; the serving path is the project.

**Status:** design and implementation plans only. No server or benchmark results exist yet.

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

## Planned local workflow

These commands are contracts for the implementation phases, not working commands yet:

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
```

Real-model serving and benchmarks will require explicitly configured local models and suitable hardware. GitHub Actions runs `make ci` as the required `ci` check. CI must remain offline after dependency installation and use tiny generated fixtures; no model downloads or GPU are required.

## Documentation

- [System overview](docs/images/system-overview.svg)
- [Request lifecycle](docs/images/request-lifecycle.svg)
- [Per-model scheduler iterations](docs/images/scheduler-iterations.svg)