"""Load the Batchwright Cap'n Proto schema through pycapnp."""

from __future__ import annotations

import os
from pathlib import Path

import capnp

SCHEMA_PATH_ENV = "BATCHWRIGHT_SCHEMA_PATH"


def _schema_path() -> Path:
    override = os.environ.get(SCHEMA_PATH_ENV)
    candidates = []
    if override:
        candidates.append(Path(override).expanduser())
    candidates.extend(
        [
            Path(__file__).resolve().parents[2] / "schema" / "batchwright.capnp",
            Path.cwd() / "schema" / "batchwright.capnp",
        ]
    )

    for candidate in candidates:
        if candidate.is_file():
            return candidate

    searched = ", ".join(str(candidate) for candidate in candidates)
    raise FileNotFoundError(f"batchwright.capnp not found; searched: {searched}")


SCHEMA_PATH = _schema_path()
schema = capnp.load(str(SCHEMA_PATH))
Envelope = schema.Envelope

__all__ = ["Envelope", "SCHEMA_PATH", "schema"]
