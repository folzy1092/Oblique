#!/usr/bin/env python3
"""Record a reviewed offline release build and the exact workload supplied by QA."""
from argparse import ArgumentParser
import hashlib
from pathlib import Path
import re

from x11 import identify, save


def file_hash(path):
    if not path.is_file() or not path.stat().st_size:
        raise ValueError("Expected a nonempty declaration")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true", required=True,
                        help="I verified release settings and offline-only behavior")
    parser.add_argument("--sha", required=True, help="40-character source commit")
    for key in ("inputs", "quality", "fixture"):
        parser.add_argument("--" + key, required=True, type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if not re.fullmatch("[0-9a-f]{40}", args.sha):
        parser.error("Invalid source commit")
    build = identify(args.binary, None)
    save(args.output, dict(profile="release", sha=args.sha,
                           artifact_sha256=build["artifact_sha256"],
                           inputs_sha256=file_hash(args.inputs),
                           fixture_sha256=file_hash(args.fixture),
                           quality_sha256=file_hash(args.quality)))


if __name__ == "__main__":
    main()
