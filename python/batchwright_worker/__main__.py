from __future__ import annotations

import argparse
import logging
import sys

from batchwright_worker import DESCRIPTION, PROJECT_NAME, __version__


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog=PROJECT_NAME, description=DESCRIPTION)
    parser.add_argument(
        "--version",
        action="version",
        version=f"{PROJECT_NAME} {__version__}",
    )
    subparsers = parser.add_subparsers(dest="command")
    subparsers.add_parser("serve", help="serve one model over framed stdio RPC")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.command == "serve":
        from batchwright_worker.server import WorkerServer

        logging.basicConfig(
            level=logging.INFO,
            stream=sys.stderr,
            format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        )

        return WorkerServer(sys.stdin.buffer, sys.stdout.buffer).run()
    print(DESCRIPTION)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
