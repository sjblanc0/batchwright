from __future__ import annotations

import subprocess
import sys

from batchwright_worker import DESCRIPTION, PROJECT_NAME, __version__


def run_module(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-m", "batchwright_worker", *args],
        capture_output=True,
        check=True,
        text=True,
    )


def test_package_metadata() -> None:
    assert PROJECT_NAME == "batchwright-worker"
    assert __version__ == "0.1.0"
    assert DESCRIPTION


def test_module_version() -> None:
    result = run_module("--version")

    assert result.stdout.strip() == "batchwright-worker 0.1.0"


def test_module_description() -> None:
    result = run_module()

    assert result.stdout.strip() == DESCRIPTION
