# Phase 6: Pre-Integration Audit and Defect Fixes

## Objective

Audit the completed implementation, tests, CI workflow, YAML configuration, Cap'n Proto contract, multi-model isolation, documentation, and benchmark provenance before the Phase 7 black-box suite. Fix defects and unsupported claims. Do not add serving features.

## Read first

- `docs/design.md`
- `.plans/README.md`
- All prior handoffs in `.plans/STATUS.md`
- `.devcontainer/Dockerfile`
- `.github/workflows/ci.yml`

Phases 0 through 5 must be complete.

## Files to create or change

```text
.devcontainer/Dockerfile              # only to correct missing system dependencies
.github/workflows/ci.yml              # only to correct missing test wiring
Makefile                              # only to correct make ci aggregation
README.md
docs/limitations.md
docs/release-checklist.md
.plans/STATUS.md
# Defect fixes and their regression tests elsewhere
```

## Audit steps

### 1. Clean local verification

Build the dev container and run every available quality gate inside it after the final edit:

```bash
.devcontainer/docker.sh build
.devcontainer/docker.sh test
```

`docker.sh test` runs `make setup` and `make ci`. For targeted diagnostics, use `.devcontainer/docker.sh run` and run the individual commands inside the container:

```bash
capnp --version
make lint
make test
make worker-smoke
make serve-smoke
make batch-smoke
make bench-smoke
make demo-check
make ci
cargo build --release
```

Do not install or run project toolchains on the host. Do not hide failures with shell fallbacks. Record exact summaries.

### 2. Test and CI coverage audit

- Confirm every code phase has its listed `## Test deliverables` present and passing.
- Confirm `make ci` includes every required unit, contract, and smoke target through Phase 5.
- Confirm `.github/workflows/ci.yml` builds the dev container and runs `.devcontainer/docker.sh test` on pull requests and pushes.
- Confirm the runner installs no project toolchains directly and the image contains Rust, Python, Cap'n Proto, and Node.
- Confirm `.devcontainer/docker.sh build` succeeds from a clean image cache and `.devcontainer/docker.sh test` runs the full suite.
- Confirm no required test is skipped, ignored, or allowed to fail through `continue-on-error`.
- Confirm failure artifacts include useful logs and test output from the mounted workspace.
- Confirm the workflow job is configured as a required check, or record the external repository setting as pending.

### 3. Architecture and configuration conformance

- Confirm Rust owns YAML validation, registry, routing, HTTP, per-model admission/scheduling, supervision, and metrics.
- Confirm Python owns one model per worker, including tokenizer, execution, sampling, and KV state.
- Confirm every completion requires `model` and there is no global/session model switch.
- Confirm streaming requests remain bound to one worker.
- Confirm there is no cross-model batching or shared KV state.
- Confirm Cap'n Proto is used over framed stdio, stdout is binary-only, and no JSON/NDJSON fallback exists.
- Confirm frame size and Cap'n Proto traversal/nesting limits are enforced.
- Confirm no tensor payload crosses the worker protocol.
- Confirm the server cannot load a model path supplied by a request.
- Confirm serial and full-recompute reference paths still exist.
- Confirm batched decode is a real same-model batched model call.
- Confirm YAML rejects unknown fields, duplicate keys/fields, duplicate model IDs, invalid IDs, and invalid limits.
- Confirm no later-scope feature slipped in: dynamic model load/unload, automatic placement, distributed serving, model upload, chat templates, custom kernels, multi-tenancy, or silent retries.

### 4. Multi-model lifecycle and failure audit

Exercise and inspect:

- Two models becoming ready at different times
- One model failing startup while the other serves
- One model's queue full while the other accepts work
- Queue timeout on one model
- Disconnect during prefill and decode on one model
- Worker exit during startup and active generation
- Malformed Cap'n Proto frame and unsupported protocol version
- Model-ID mismatch between router and worker
- Context/output limit on one model
- Shutdown with active work on multiple models
- Sequence-ID reuse after cleanup
- Slow client with a full outbound buffer
- CORS allowed and denied origins

Every path must have one terminal outcome and release admission, stream, sequence, and KV state. One worker's failure must not interrupt healthy models. No request path may panic on untrusted input.

### 5. Privacy and public-demo audit

- Normal logs contain no prompt or completion content.
- Metric labels contain only bounded dimensions, including configured model IDs; no request IDs, paths, prompts, or arbitrary errors.
- Demo assets make no third-party requests.
- Demo does not persist prompts/completions.
- Model dropdown uses `/v1/models` and sends the selected model per request.
- Deployment examples contain no real hostnames, personal paths, credentials, or tokens.
- Public listener is behind the documented proxy limits; worker stdio and Cap'n Proto endpoints are not exposed.
- CORS is described as browser policy, not authentication.

### 6. Benchmark provenance

- Every report has `fixture` set correctly and identifies its model ID(s).
- Fixture reports are excluded from portfolio performance claims.
- Real reports include raw per-request records, model/hardware/config metadata, and matching workload comparisons.
- Multi-model reports separate per-model results from aggregate host results.
- README and demo numbers link to real reports or say “not yet measured.”
- No placeholder chart is presented as a result.

Real-model validation and real benchmark runs belong to the Phase 7 final gate. Mark them not run here unless the user explicitly supplied models and hardware.

### 7. Documentation

Create `docs/limitations.md` covering:

- One host, one worker per configured model, no automatic placement or memory isolation
- Supported Hugging Face architecture/format contract
- Contiguous KV allocation and its limitations
- Model-family/cache-format assumptions
- Tokenizer detokenization caveats
- Cap'n Proto toolchain and schema compatibility requirements
- Public-demo abuse and privacy boundaries
- Real-model validation status

Create `docs/release-checklist.md` with exact commands, results, artifact paths, and remaining limitations. Mark Phase 7 black-box integration as pending. Verify all Markdown links and parse all SVG files as XML.

### 8. Optional dependency audit

If `cargo audit` and `pip-audit` are already available, run them and record findings. If unavailable, record that fact; do not install global tools or claim the audit passed.

## Test deliverables

- A regression test for every defect fixed in this phase, at the owning unit or contract layer.
- No fix may rely only on a future Phase 7 integration test when the defect can be reproduced in a unit or contract test.
- Any new test target must be added to `make ci` and the GitHub Actions workflow.
- Updated exact test commands and results in `STATUS.md`.

## CI deliverables

- The GitHub Actions `ci` check must cover every Phase 0 through Phase 5 test and smoke target.
- The required `ci` check must pass after fixes, or be explicitly recorded as pending with the external reason.
- If repository access permits, confirm `ci` is configured as a required status check for pull requests.
- Uploaded failure artifacts must include the failing test command and server/worker logs.

## Acceptance

```bash
.devcontainer/docker.sh build
.devcontainer/docker.sh test
```

For targeted diagnostics, run the individual make and Cargo commands inside `.devcontainer/docker.sh run`. Documentation links and SVG XML validation must pass. Every audit item must be marked pass, corrected with a regression test, not applicable with rationale, or blocked with evidence.

Expected: the dev-container build and all containerized gates pass, the required GitHub Actions `ci` check is green when a remote is available, and no unsupported release claim remains. Phase 7 has not run yet and must not be reported as complete.

## Handoff

Append exact dev-container build and test summaries, test additions, CI status, audit results, artifact paths, and remaining blockers to `.plans/STATUS.md`. State explicitly that Phase 7 is pending.

## Done when

The repository is ready for black-box system integration: the dev container builds with only Docker on the host, all current tests pass inside it and in the required CI check, coverage gaps are closed, documentation is honest, and no unresolved defect is intentionally deferred to Phase 7.