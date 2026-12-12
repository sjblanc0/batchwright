#!/usr/bin/env bash
set -euo pipefail

if [[ "$#" -ne 2 ]]; then
  echo "usage: $0 <ruff-binary> <format|lint>" >&2
  exit 2
fi

ruff="$PWD/$1"
mode="$2"

if [[ ! -x "$ruff" ]]; then
  copied="$(mktemp)"
  trap 'rm -f "$copied"' EXIT
  cp "$ruff" "$copied"
  chmod +x "$copied"
  ruff="$copied"
fi

if [[ "$mode" == "format" ]]; then
  exec "$ruff" format --check python tests/worker tests/batch tests/transport tests/batch tests/transport
fi

if [[ "$mode" == "lint" ]]; then
  exec "$ruff" check python tests/worker tests/batch tests/transport
fi

echo "unknown mode: $mode" >&2
exit 2
