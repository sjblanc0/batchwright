PYTHON ?= python3
VENV ?= .venv
PY = $(VENV)/bin/python
PIP = $(PY) -m pip
CAPNP ?= capnp

.PHONY: setup test lint format ci

setup:
	@command -v "$(CAPNP)" >/dev/null 2>&1 || { \
		echo "error: missing Cap'n Proto compiler"; \
		echo "install capnproto (for example: sudo apt-get install capnproto libcapnp-dev)"; \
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

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	$(PY) -m ruff check python

format:
	cargo fmt
	$(PY) -m ruff format python
	$(PY) -m ruff check --fix python

ci: lint test
