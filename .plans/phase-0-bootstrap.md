# Phase 0: Repository and Toolchain Bootstrap

## Objective

Create a minimal Rust binary and Python package with local-only Python tooling, Cap'n Proto toolchain checks, formatting, linting, and tests. No server, schema, or model code yet.

## Read first

- `docs/design.md`, sections 3–5
- `.plans/project-overview.md`, Repository layout
- `.plans/README.md`

## Files to create or change

```text
.gitignore
.python-version
.github/workflows/ci.yml
Cargo.toml
rust-toolchain.toml
pyproject.toml
Makefile
README.md
src/main.rs
src/lib.rs
tests/cli.rs
python/batchwright_worker/__init__.py
python/batchwright_worker/__main__.py
python/tests/test_package.py
```

## Steps

1. Configure a Rust package named `batchwright`, version `0.1.0`, edition 2021.
   - `rust-toolchain.toml` uses stable with `rustfmt` and `clippy`.
   - Add `clap` for the CLI. Add only test dependencies needed for CLI assertions.
   - `src/lib.rs` exposes the package version.
   - `src/main.rs` supports `--version` and a short description without starting a server.
2. Configure a Python distribution named `batchwright-worker`, version `0.1.0`, import package `batchwright_worker`, using a `python/` source layout.
   - Support Python 3.11 and 3.12.
   - Development dependencies: pytest and Ruff.
   - Do not add PyTorch, Transformers, or pycapnp until Phase 1.
   - `python -m batchwright_worker --version` prints `batchwright-worker 0.1.0`.
3. Add a Makefile with `PYTHON ?= python3`, `VENV ?= .venv`, and `PY = $(VENV)/bin/python`.
   - `setup`: verify `capnp --version` is available and print an actionable prerequisite error if missing; create the venv if absent; upgrade pip inside it; install the editable Python package with dev dependencies; run `cargo fetch`.
   - `test`: run `cargo test` and `$(PY) -m pytest python/tests`.
   - `lint`: run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and Ruff checks over `python`.
   - `format`: run `cargo fmt`, Ruff formatting, and Ruff safe fixes.
   - `ci`: run `make lint` and `make test`. Later phases extend this target with their required test and smoke checks.
   - Every target must stop on failure.
4. Document that the Cap'n Proto compiler/development toolchain is a system prerequisite, like Rust and Python. Do not install it into system Python or hide a missing toolchain behind a skipped check.
5. Add `.gitignore` entries for `target/`, `.venv/`, Python caches, `.pytest_cache/`, `.ruff_cache/`, generated Cap'n Proto Python bindings, `artifacts/`, local models, checkpoints, logs, and OS/editor noise. Do not ignore `.plans/`, `docs/`, or `schema/`.
6. Update README with actual Phase 0 setup/test/lint commands and retain the explicit “not implemented” status for serving and benchmarks.
7. Add behavioral tests:
   - Rust CLI returns success and prints `batchwright 0.1.0` for `--version`.
   - Python import exposes `0.1.0`; module CLI prints `batchwright-worker 0.1.0`.
   - Do not test file contents.
8. Add `.github/workflows/ci.yml` with a required `ci` job triggered by pull requests and pushes.
   - Use Ubuntu, stable Rust, Python 3.11, and install the Cap'n Proto compiler/development package before `make setup`.
   - Enable Rust and pip caching.
   - Run `make setup` and `make ci`. Do not require secrets, a GPU, a real model, or an external model API.
   - The plan assumes the repository maintainer marks the `ci` job as a required status check. Record that external setting as pending if it cannot be configured here.

## Test deliverables

- `tests/cli.rs` uses Rust libtest plus `assert_cmd`: `--version` output/exit status and invalid-argument behavior.
- `python/tests/test_package.py` uses pytest: package import/version and module CLI output.
- `make test` runs both suites offline.
- `make ci` runs lint and test and must fail on any test failure.

## CI deliverables

- `.github/workflows/ci.yml` runs `make setup` and `make ci` on pull requests and pushes.
- The phase is not complete until the workflow is syntactically valid, the `ci` job passes when a remote is available, and the job is configured as a required check. If no remote is available, record the check as pending.

## Acceptance

Run from the repository root after the final edit:

```bash
capnp --version
make setup
make lint
make test
make ci
cargo run --quiet -- --version
.venv/bin/python -m batchwright_worker --version
```

Expected:

- Setup writes only inside the repository, Cargo's normal cache, and normal user cache locations, apart from the documented preinstalled Cap'n Proto toolchain.
- Rustfmt and clippy report no errors.
- Ruff reports no errors.
- All Rust and Python tests pass.
- CLI outputs are exactly `batchwright 0.1.0` and `batchwright-worker 0.1.0`.
- No model or network dataset is downloaded by tests.
- The GitHub Actions `ci` check is green when a remote is available, or explicitly recorded as pending with the reason.

## Handoff

Record exact test summaries, `make ci` result, local or GitHub Actions CI status, Cap'n Proto version, and CLI output in `.plans/STATUS.md`. Note any platform-specific toolchain issue; do not work around it with system Python installation.

## Done when

A fresh agent can create the local environment, run both language toolchains, execute `make ci`, and see the required GitHub Actions check configured. No later phase is needed to bootstrap CI.