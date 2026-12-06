# Phase 0: Repository, Dev Container, and Toolchain Bootstrap

## Objective

Create a minimal Rust binary and Python package with all project toolchains inside a dev container. Add formatting, linting, test, and GitHub Actions gates. No server, schema, or model code yet.

## Read first

- `docs/design.md`, sections 3–5
- `.plans/project-overview.md`, Repository layout
- `.plans/README.md`

## Files to create or change

```text
.gitignore
.python-version
.dockerignore
.devcontainer/Dockerfile
.devcontainer/devcontainer.json
.devcontainer/docker.sh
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
   - Support Python 3.11 and 3.12; the dev container uses Ubuntu 24.04's Python 3.12.
   - Development dependencies: pytest and Ruff.
   - Do not add PyTorch, Transformers, or pycapnp until Phase 1.
   - `python -m batchwright_worker --version` prints `batchwright-worker 0.1.0`.
3. Create the dev container. This is the only supported project toolchain environment.
   - Base image: Ubuntu 24.04.
   - Install build tools, Cap'n Proto compiler and development headers, Python 3.12 with venv/pip and development headers, and Node 22.
   - Create a non-root `vscode` user with passwordless sudo; install stable Rust, rustfmt, and clippy as that user.
   - Set the workspace to `/workspaces/batchwright` and expose port 8080.
   - `devcontainer.json` uses the `vscode` user, enables UID remapping, mounts the repository, and runs `make setup` after creation.
   - `docker.sh` supports `build`, `run`, and `test`. `build` passes the host UID/GID so bind-mounted workspace files remain writable. `test` runs `make setup` and `make ci` in the container.
   - Host prerequisites are Docker and, for editor integration, VS Code with Dev Containers. Do not install Rust, Python, Cap'n Proto, Node, or model libraries on the host.
4. Add a Makefile with `PYTHON ?= python3`, `VENV ?= .venv`, and `PY = $(VENV)/bin/python`.
   - `setup`: verify `capnp --version` inside the container; create the venv if absent; upgrade pip inside it; install the editable Python package with dev dependencies; run `cargo fetch`.
   - `test`: run `cargo test` and `$(PY) -m pytest`.
   - `lint`: run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and Ruff checks over `python`.
   - `format`: run `cargo fmt`, Ruff formatting, and Ruff safe fixes.
   - `ci`: run `make lint` and `make test`. Later phases extend this target with their required test and smoke checks.
   - Every target must stop on failure.
5. Add `.gitignore` entries for `target/`, `.venv/`, Python caches, `.pytest_cache/`, `.ruff_cache/`, generated Cap'n Proto Python bindings, `artifacts/`, local models, checkpoints, logs, and OS/editor noise. Do not ignore `.plans/`, `docs/`, `schema/`, or `.devcontainer/`.
6. Add `.dockerignore` for VCS data, virtual environments, Rust build output, reports, local models, caches, and logs.
7. Update README with the dev-container build, shell, and test commands, plus the commands to run inside the container. State that serving, benchmarks, and demo features are not implemented.
8. Add behavioral tests:
   - Rust CLI returns success and prints `batchwright 0.1.0` for `--version`.
   - Python import exposes `0.1.0`; module CLI prints `batchwright-worker 0.1.0`.
   - Do not test file contents.
9. Add `.github/workflows/ci.yml` with a required `ci` job triggered by pull requests and pushes.
   - Check out the repository.
   - Build the dev-container image with `.devcontainer/docker.sh build`.
   - Run `.devcontainer/docker.sh test` to execute `make setup` and `make ci` inside the image.
   - Do not install project toolchains on the GitHub runner; Docker is only the execution substrate.
   - Do not require secrets, a GPU, a real model, or an external model API.
   - The plan assumes the repository maintainer marks the `ci` job as a required status check. Record that external setting as pending if it cannot be configured here.

## Test deliverables

- `tests/cli.rs` uses Rust libtest plus `assert_cmd`: `--version` output/exit status and invalid-argument behavior.
- `python/tests/test_package.py` uses pytest: package import/version and module CLI output.
- `make test` runs both suites offline inside the dev container.
- `make ci` runs lint and test and must fail on any test failure.
- `.devcontainer/docker.sh test` must pass from a fresh checkout with no host project toolchains installed.

## CI deliverables

- `.github/workflows/ci.yml` builds the dev-container image and runs `.devcontainer/docker.sh test` on pull requests and pushes.
- The workflow installs no project toolchains directly on the runner.
- The phase is not complete until the `ci` job passes when a remote is available, and the job is configured as a required check. If branch protection cannot be enabled, record that limitation without claiming enforcement.
- If no remote is available, record the check as pending.

## Acceptance

Run from the repository root after the final edit:

```bash
.devcontainer/docker.sh build
.devcontainer/docker.sh test
docker run --rm batchwright-dev:local bash -lc 'capnp --version && rustc --version && python3 --version && node --version'
```

Expected:

- The image builds with only Docker on the host.
- `make setup`, `make lint`, `make test`, and `make ci` pass inside the container.
- The container reports Cap'n Proto, Rust, Python, and Node versions.
- Rustfmt and clippy report no errors.
- Ruff reports no errors.
- All Rust and Python tests pass.
- CLI outputs are exactly `batchwright 0.1.0` and `batchwright-worker 0.1.0`.
- No model or network dataset is downloaded by tests.
- The GitHub Actions `ci` check is green when a remote is available, or explicitly recorded as pending with the reason.

## Handoff

Record the image build result, exact container test summaries, `make ci` result, GitHub Actions status, toolchain versions, and CLI output in `.plans/STATUS.md`. Note any platform-specific Docker or dev-container issue. Do not add host toolchain workarounds.

## Done when

A fresh host with Docker can build the dev container, run all Phase 0 tests inside it, and see the required GitHub Actions check attempt. No project toolchain is installed on the host.