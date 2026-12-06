#!/usr/bin/env bash
set -euo pipefail

IMAGE="${BATCHWRIGHT_DEV_IMAGE:-batchwright-dev:local}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
    echo "Usage: $0 {build|run|test}" >&2
}

build_image() {
    docker build \
        --build-arg "USER_UID=$(id -u)" \
        --build-arg "USER_GID=$(id -g)" \
        --file "${ROOT_DIR}/.devcontainer/Dockerfile" \
        --tag "${IMAGE}" \
        "${ROOT_DIR}"
}

run_shell() {
    docker run --rm --interactive --tty \
        --volume "${ROOT_DIR}:/workspaces/batchwright" \
        --workdir /workspaces/batchwright \
        "${IMAGE}" \
        bash
}

run_tests() {
    docker run --rm \
        --volume "${ROOT_DIR}:/workspaces/batchwright" \
        --workdir /workspaces/batchwright \
        "${IMAGE}" \
        bash -lc "make setup && make ci"
}

if [[ "$#" -ne 1 ]]; then
    usage
    exit 2
fi

case "$1" in
    build)
        build_image
        ;;
    run)
        run_shell
        ;;
    test)
        run_tests
        ;;
    *)
        usage
        exit 2
        ;;
esac
