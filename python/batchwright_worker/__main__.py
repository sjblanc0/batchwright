from __future__ import annotations

import argparse

from batchwright_worker import DESCRIPTION, PROJECT_NAME, __version__


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog=PROJECT_NAME, description=DESCRIPTION)
    parser.add_argument(
        "--version",
        action="version",
        version=f"{PROJECT_NAME} {__version__}",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    build_parser().parse_args(argv)
    print(DESCRIPTION)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
