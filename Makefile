PYTHON ?= python3
VENV ?= .venv
PY = $(VENV)/bin/python
PIP = $(PY) -m pip
CAPNP ?= capnp
TORCH_INDEX_URL ?= https://download.pytorch.org/whl/cpu

.PHONY: check-capnp schema-check setup test worker-smoke format-check lint format ci

check-capnp:
	@command -v "$(CAPNP)" >/dev/null 2>&1 || { \
		echo "error: missing Cap'n Proto compiler"; \
		echo "run project commands inside the dev container: .devcontainer/docker.sh run"; \
		echo "or pass CAPNP=/path/to/capnp"; \
		exit 1; \
	}

schema-check:
	$(PY) -c 'from batchwright_worker.schema import schema; assert schema.Envelope'

setup: check-capnp
	@$(CAPNP) --version
	test -x $(PY) || $(PYTHON) -m venv $(VENV)
	$(PIP) install --upgrade pip
	$(PIP) install --index-url "$(TORCH_INDEX_URL)" torch
	$(PIP) install -e '.[dev]'
	$(MAKE) schema-check VENV="$(VENV)"
	cargo fetch

test:
	cargo test
	$(PY) -m pytest

worker-smoke:
	$(PY) scripts/worker_smoke.py

format-check:
	cargo fmt --check
	$(PY) -m ruff format --check python scripts

lint: schema-check
	cargo clippy --all-targets -- -D warnings
	$(PY) -m ruff check python scripts

format:
	cargo fmt
	$(PY) -m ruff format python scripts
	$(PY) -m ruff check --fix python scripts

ci: format-check lint test worker-smoke
