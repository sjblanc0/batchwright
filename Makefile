PYTHON ?= python3
VENV ?= .venv
PY = $(VENV)/bin/python
PIP = $(PY) -m pip
CAPNP ?= capnp

.PHONY: setup test format-check lint format ci

setup:
	@command -v "$(CAPNP)" >/dev/null 2>&1 || { \
		echo "error: missing Cap'n Proto compiler"; \
		echo "run project commands inside the dev container: .devcontainer/docker.sh run"; \
		echo "or pass CAPNP=/path/to/capnp"; \
		exit 1; \
	}
	@$(CAPNP) --version
	test -x $(PY) || $(PYTHON) -m venv $(VENV)
	$(PIP) install --upgrade pip
	$(PIP) install -e '.[dev]'
	cargo fetch

test:
	cargo test
	$(PY) -m pytest

format-check:
	cargo fmt --check
	$(PY) -m ruff format --check python

lint:
	cargo clippy --all-targets -- -D warnings
	$(PY) -m ruff check python

format:
	cargo fmt
	$(PY) -m ruff format python
	$(PY) -m ruff check --fix python

ci: format-check lint test
