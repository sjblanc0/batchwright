# Batchwright: Implementation Plans

Ordered implementation briefs for a smaller coding model or a fresh agent session. [`docs/design.md`](../docs/design.md) is the architecture source of truth. These plans define **what to change, in which order, and how to prove it works**.

## Current state

Documentation and architecture diagrams exist. The specification requires YAML configuration, concurrent multi-model serving, per-request model routing, one worker per model, and Cap'n Proto RPC. Implementation has not started. No command in the README works yet, and no benchmark or model-quality result has been measured.

Internal project details moved out of the public design are in [project-overview.md](project-overview.md).

## Dependency order

```text
phase-0-bootstrap
  └─ phase-1-worker-reference
       └─ phase-2-serial-server
            └─ phase-3-batched-runtime
                 └─ phase-4-benchmarks
                      └─ phase-5-demo-deployment
                           └─ phase-6-pre-integration-audit
                                └─ phase-7-integration-testing
```

Execute in order. A phase may fix defects in earlier code, but it must not implement later-phase features early. If a prerequisite is incomplete, stop and report it.

Phase 6 fixes defects found before the black-box suite. Phase 7 is the final full-system integration gate.

## Rust and Python test frameworks

Rust unit and contract tests use the **built-in libtest harness**, declared with `#[test]` and run through `cargo test`. There is no separate third-party Rust unit-test framework.

- Async tests use `#[tokio::test]`.
- CLI behavior uses `assert_cmd` and `predicates`.
- HTTP handler behavior uses in-process requests through `tower::ServiceExt::oneshot`.
- Supervisor and process tests spawn real child processes.
- Rust integration test binaries still run through `cargo test --test ...`.
- Do not introduce `rstest`, `test-case`, `mockall`, or another Rust test framework without explicit approval.

Python worker tests use pytest. The Phase 7 black-box system suite uses pytest with subprocess orchestration and HTTPX. Phase 7 tests only public process and HTTP interfaces; it must not import Rust internals. The demo's pure JavaScript behavior uses Node's built-in `node:test` runner in Phase 5, with no npm dependencies.

## Test deliverables policy

Every phase that delivers code must include a `## Test deliverables` section and the tests themselves in that phase.

- Tests are a phase deliverable, not a follow-up task.
- Phase 7 does not backfill missing unit or contract tests.
- Every defect fixed in Phase 6 or Phase 7 needs a regression test at the owning layer.
- Tests must be offline, deterministic, bounded, and safe to run concurrently unless they explicitly manipulate processes or ports.
- Unit tests must not require a GPU or a downloaded model. Generated tiny fixtures only.
- Process-level tests must clean up child processes, temporary directories, and ports.
- A phase cannot be complete if a listed test is missing, skipped without an approved reason, or failing.

## Dev container and GitHub Actions CI

All local project toolchains and dependencies live in `.devcontainer`: Rust, Python, Cap'n Proto, Node, and build tools. The host requires Docker and, for editor integration, VS Code with Dev Containers.

- Phase 0 creates `.devcontainer/Dockerfile`, `.devcontainer/devcontainer.json`, and `.devcontainer/docker.sh`.
- Use `.devcontainer/docker.sh build` to build and `.devcontainer/docker.sh run` for a shell. `.devcontainer/docker.sh test` runs `make setup` and `make ci` inside the container.
- Do not install project toolchains on the host. A missing host dependency is not a reason to add one; add it to the image.
- Phase 0 creates `.github/workflows/ci.yml`. Pull requests and pushes to the default branch run the required `ci` job.
- The `ci` job builds the dev-container image and runs `make setup` plus `make ci` inside it. The GitHub runner is not a project dependency environment.
- Each phase that adds a toolchain updates `.devcontainer/Dockerfile`. Each phase that adds tests extends `make ci`.
- CI must be offline after image and dependency installation: no model downloads, GPU, external model APIs, or secrets.
- CI uses generated fixtures and uploads server/worker logs plus pytest results when a job fails.
- After pushing, the phase is not complete until its GitHub Actions `ci` check passes. If no remote or branch-protection access exists, record the check as pending and do not claim it passed.
- Configure the workflow's job as a required status check in repository settings. This is an external setting, not something the workflow file can prove.
- Phase 7 adds `e2e` and `e2e-chaos` to the same required `ci` job unless runtime makes a separate required job necessary.

## How to delegate one phase

Start a fresh session at `/home/steph/projects/batchwright` with:

```text
Read docs/design.md, .plans/README.md, .plans/STATUS.md, and
.plans/phase-N-name.md. Implement only that phase. Preserve existing user
changes. Do not download a model or invent benchmark results. Add and run the
phase's test deliverables. Extend make ci and the GitHub Actions workflow when
the phase requires it. Run every acceptance check after your final edit, and
confirm the required CI check passes when a remote is available. Update
.plans/STATUS.md with exact commands and results. If a check fails, fix the
cause or report the blocker; never mark the phase complete with unrun or
failing checks.
```

Give the agent any required local model path only for explicit real-model validation. CI and ordinary phase work must use generated fixtures.

## Global engineering rules

- Work from `/home/steph/projects/batchwright`.
- Human-authored server/model/workload configuration is YAML. Reports remain JSON. Hugging Face model artifacts keep their native files.
- Rust owns YAML validation, the immutable model registry, HTTP, per-model admission/scheduling, worker supervision, routing, and metrics.
- There is one Python worker process per configured model. Python owns that model's tokenizer, execution, sampling, and KV state.
- Every completion names `model`. Routing is per request; there is no mutable global/session model switch.
- A streaming request stays bound to one model/worker. Queues, schedulers, readiness, and failures are independent per model.
- Never batch sequences from different models together or share KV state.
- Use Cap'n Proto schemas and wire encoding over explicitly framed stdio. Do not replace it with JSON/NDJSON or add a generic RPC runtime.
- Bound RPC frame size and Cap'n Proto traversal/nesting. stdout is binary RPC; stderr is diagnostics.
- Use existing PyTorch/Transformers kernels. Do not add a tensor library, custom CUDA kernel, or quantization path.
- Keep one host and an explicitly configured registry. Do not add dynamic model load/unload, automatic GPU placement, distributed serving, model upload, chat templates, or multi-tenancy.
- Keep the serial path after batching lands. Keep the full-recompute reference path after caching lands.
- Keep project toolchains inside `.devcontainer`. Do not install Rust, Python, Cap'n Proto, Node, or model libraries on the host. `make setup` runs inside the container and creates `.venv/`.
- Use Makefile targets for verification. A phase that introduces a target must make it fail on error; never append `|| true`.
- Tests must exercise behavior, not file contents or shape-only success.
- A code phase is incomplete without its listed tests, passing acceptance checks, and the required GitHub Actions `ci` check. Extend `make ci` and the workflow in the same phase that adds the tests.
- No model downloads in CI. Real-model checks are explicit user actions.
- Never log prompt or completion content in normal server operation.
- Never put synthetic benchmark numbers in README, demo assets, or reports presented as measurements. Fixture reports must say `fixture: true`.
- Metric labels must be bounded. Configured model IDs are allowed; request IDs, prompts, paths, worker commands, and exception strings are forbidden.
- Preserve lifecycle semantics: one terminal outcome per request, explicit cancellation, no stale KV state, no cross-model routing.
- Do not create git commits, publish artifacts, change licenses, or deploy anything unless the user asks.
- If implementation reveals a design flaw, record it in `STATUS.md`; update `docs/design.md` only with a clear rationale and corresponding tests.

## Shared commands

Introduced incrementally:

| Command | Introduced | Meaning |
|---|---:|---|
| `.devcontainer/docker.sh build` | 0 | Build the development image with all project toolchains. |
| `.devcontainer/docker.sh run` | 0 | Open a shell in the dev container with the repository mounted. |
| `.devcontainer/docker.sh test` | 0 | Run `make setup` and `make ci` inside the dev container. |
| `make setup` | 0 | Run inside the dev container: check Cap'n Proto, create `.venv`, install dependencies, generate bindings, fetch Rust dependencies. |
| `make ci` | 0 | Aggregate CI target. Phase 0 runs lint and test; each later phase adds its required test/smoke targets. |
| `make test` | 0 | Offline Rust libtest and Python pytest unit/contract suites. |
| `make lint` | 0 | Rust formatting/clippy, Ruff, schema and config checks. |
| `make format` | 0 | Format Rust and Python; review the resulting diff. |
| `make worker-smoke` | 1 | Exercise one real worker's Cap'n Proto protocol with a generated tiny fixture. |
| `make serve-smoke` | 2 | Exercise two fake models through the real Rust server: routing, readiness, completion, SSE, overload, failure isolation, shutdown. |
| `make batch-smoke` | 3 | Exercise per-model continuous batching, staggered generation, parity, and cross-model isolation. |
| `make bench-smoke` | 4 | Validate per-model/multi-model timing and report schemas with fixtures; makes no performance claim. |
| `make demo-check` | 5 | Run Rust CORS tests, Python YAML/config checks, and Node built-in tests for demo-only JavaScript. |
| `make e2e` | 7 | Black-box happy-path and contract integration suite using release-build artifacts, generated models, and real child processes. |
| `make e2e-chaos` | 7 | Black-box fault suite: worker death, startup failure, RPC violations, queue isolation, cancellation, and shutdown cleanup. |

## Required handoff format

Append to `.plans/STATUS.md` after each implementation session:

```text
Status: complete | blocked | failed
Changed files: ...
Tests added: ...
Commands run: exact commands
Results: exact pass/fail summaries
Artifacts: paths, if any
Deviations: none or rationale
Next phase prerequisites: ...
```

“Looks correct,” “should pass,” and shape-only checks are not completion evidence.

## Whole-project definition of done

1. `.devcontainer/docker.sh build` succeeds with only Docker on the host.
2. Offline setup, lint, tests, and all smoke targets pass inside the dev container from a fresh checkout.
3. Every code phase has its listed tests present and passing.
4. The GitHub Actions `ci` check builds the dev container, runs all required test/smoke/e2e targets, and passes on pull requests.
5. YAML defines at least two models with independent workers, queues, schedulers, limits, and readiness.
6. Every completion requires `model`; routing and worker-side model validation reject mismatches.
7. One worker's failure does not affect healthy models, and one model's full queue does not block another.
8. The real Rust server serves real Python workers using generated fixtures.
9. Reference/cached and serial/batched greedy outputs agree exactly on fixture tests.
10. Batched execution performs actual same-model batched tensor work; it is not a loop presented as batching.
11. Admission, queue timeout, disconnect cancellation, worker failure, context limits, RPC limits, and shutdown have behavioral tests.
12. Metrics and timing calculations are tested and use bounded labels.
13. Benchmarks emit raw per-request results, identify the model, and separate fixture reports from real measurements.
14. The static demo reads `/v1/models`, switches models per request, and displays real responses/metrics without synthetic performance claims.
15. Phase 7 passes the black-box two-model, streaming, isolation, failure, and cleanup suite against release-build artifacts.
16. Public deployment guidance includes YAML validation, request/output/concurrency/queue limits, and reverse-proxy controls.
17. Documentation states limitations and contains no unsupported speed, quality, novelty, compatibility, or production-readiness claim.