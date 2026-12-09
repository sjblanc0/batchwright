#!/usr/bin/env bash
set -euo pipefail

if [[ "$#" -ne 2 ]]; then
    echo "usage: $0 <worker-smoke> <worker-binary>" >&2
    exit 2
fi

exec "$PWD/$1" --worker-bin "$PWD/$2"
