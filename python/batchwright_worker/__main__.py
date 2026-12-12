from __future__ import annotations

import argparse
import logging
import os
import sys
from pathlib import Path

from batchwright_worker import DESCRIPTION, PROJECT_NAME, __version__


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog=PROJECT_NAME, description=DESCRIPTION)
    parser.add_argument(
        "--version",
        action="version",
        version=f"{PROJECT_NAME} {__version__}",
    )
    subparsers = parser.add_subparsers(dest="command")

    serve = subparsers.add_parser("serve", help="serve one model over a framed worker transport")
    serve.add_argument(
        "--config",
        required=True,
        type=Path,
        help="worker-local YAML configuration",
    )

    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.command == "serve":
        from batchwright_worker.config import WorkerConfigError, load_worker_config
        from batchwright_worker.server import WorkerServer
        from batchwright_worker.transport import (
            AuthenticationError,
            StdioTransport,
            TcpTransport,
            TransportError,
            listen,
        )

        logging.basicConfig(
            level=logging.INFO,
            stream=sys.stderr,
            format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        )

        try:
            config = load_worker_config(args.config)
        except (OSError, WorkerConfigError) as exc:
            print(f"batchwright-worker: invalid worker configuration: {exc}", file=sys.stderr)
            return 1

        if config.transport.kind == "stdio":
            transport = StdioTransport(sys.stdin.buffer, sys.stdout.buffer)
            return WorkerServer(None, None, config=config, transport=transport).run()

        token = None
        if config.transport.auth_token_env:
            token = os.environ.get(config.transport.auth_token_env)
            if not token:
                print(
                    "batchwright-worker: missing auth token environment variable "
                    f"{config.transport.auth_token_env}",
                    file=sys.stderr,
                )
                return 1

        assert config.transport.listen is not None

        try:
            listener = listen(config.transport.listen, tls=config.transport.tls)
        except (OSError, TransportError) as exc:
            print(f"batchwright-worker: cannot listen: {exc}", file=sys.stderr)
            return 1

        try:
            transport = TcpTransport.accept(
                listener,
                tls=config.transport.tls,
                auth_token=token,
            )
        except (OSError, AuthenticationError, TransportError) as exc:
            print(f"batchwright-worker: connection failed: {exc}", file=sys.stderr)
            return 1
        finally:
            listener.close()

        return WorkerServer(None, None, config=config, transport=transport).run()

    print(DESCRIPTION)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
