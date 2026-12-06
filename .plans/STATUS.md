# Implementation Status

Last updated: Phase 0 dev-container migration under CI verification

| Phase | Status | Evidence | Deviations / blockers |
|---|---|---|---|
| 0: Bootstrap | dev-container migration: local checks pass, required CI pending | Dev-container `make ci`: 3 Rust CLI tests, 3 Python package tests | Host Cap'n Proto removed; all toolchains live in `.devcontainer`. Branch protection pending GitHub Pro or public visibility. |
| 1: Worker and reference generation | not started | n/a | n/a |
| 2: Multi-model serial HTTP server | not started | n/a | n/a |
| 3: Per-model batched runtime and scheduler | not started | n/a | n/a |
| 4: Benchmarks | not started | n/a | n/a |
| 5: Demo and deployment | not started | n/a | n/a |
| 6: Pre-integration audit and fixes | not started | n/a | n/a |
| 7: Full-system integration testing | not started | n/a | n/a |

## Handoff log

Append a dated entry after each implementation session. Include exact commands and results; do not overwrite earlier failures or deviations.

### 2026-12-06: Phase 0 dev-container migration

Status: local checks pass, required GitHub Actions check pending

The initial host-based Cap'n Proto setup was removed during Phase 0 review. All project toolchains now come from the dev container: Rust, Python, Cap'n Proto, Node, and build tools. The host requires Docker only.

Changes:

- Added `.devcontainer/Dockerfile`, `.devcontainer/devcontainer.json`, and `.devcontainer/docker.sh`.
- Added `.dockerignore`.
- Updated GitHub Actions to build the dev-container image and run `.devcontainer/docker.sh test` inside it.
- Removed the host Cap'n Proto install under `$HOME/.local/opt/capnp` and its `$HOME/.local/bin/capnp` wrapper.
- Removed the host-created `.venv` and `target` directories before container verification.
- Updated README and plans so project dependencies are container-only.

Commands run:

```bash
.devcontainer/docker.sh build
docker run --rm batchwright-dev:local bash -lc 'capnp --version && rustc --version && python3 --version && node --version'
.devcontainer/docker.sh test
```

Results:

- Dev-container image built successfully.
- Toolchains inside the image: Cap'n Proto 1.0.1, Rust 1.100.1, Python 3.12.3, Node 22.23.5.
- `make setup` and `make ci` passed inside the container.
- Rust: 3 CLI tests passed.
- Python: 3 package tests passed.
- Host verification after removal: `capnp` is not on `PATH`; the local install directory and wrapper are gone.

Deviations and blockers:

- The new dev-container GitHub Actions run is pending after this commit.
- Branch protection on `main` cannot be enabled on a private repository on the free GitHub plan. The check runs but is advisory until the repository becomes public or the plan changes.

Next phase prerequisites:

- The required GitHub Actions `ci` check must pass on this dev-container revision.
- User must merge the Phase 0 branch before Phase 1 starts.
- Phase 1 must keep all Phase 0 tests, container rules, and CI gates passing.
