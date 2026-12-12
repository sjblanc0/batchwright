"""Run pytest inside the Bazel test runfiles tree."""

from __future__ import annotations

import os
import sys
from pathlib import Path

import pytest

workspace = Path(os.environ["TEST_SRCDIR"]) / os.environ["TEST_WORKSPACE"]
os.chdir(workspace)

raise SystemExit(pytest.main(sys.argv[1:]))
