#!/usr/bin/env python3
"""Regenerate the structural baseline from two already available Git objects."""

import argparse
import csv
from io import StringIO
from evidence import progress
from pathlib import Path

from catalog import (data_rows, labels, methods, modules, python_files, route,
                     sdk_rows, section_rows, shortcut_rows, source_options)
from native import native_rows, experimental_rows, block_rows
from settings import MIG_COLUMNS, PARITY_COLUMNS, custom_rows, rules
from source import ROOT, Snapshot, source_manifest, tl_rows, require


def serialize(header, rows):
    out = StringIO()
    writer = csv.writer(out, delimiter="\t", lineterminator="\n")
    writer.writerow(header)
    ids = set()
    for row in rows:
        require(len(row) == len(header), "Bad column count at " + row[0])
        require(all(isinstance(v, str) and not set(v).intersection("\t\n\r") for v in row),
                "Unsupported cell at " + row[0])
        if header[0] == "id":
            require(row[0] not in ids, "Duplicate id " + row[0])
            ids.add(row[0])
        writer.writerow(row)
    return out.getvalue().encode()


def build(s, project):
    reviewed = rules(project / "crates/migration/src/rules.rs")
    migration = list(data_rows(s))
    parity = []
    for pairs in (custom_rows(s, reviewed), native_rows(s), block_rows(s), experimental_rows(s)):
        for change, feature in pairs:
            migration.append(change)
            if feature:
                parity.append(feature)
    tl = list(tl_rows(s))
    parity.extend(methods(tl))
    for generate in (modules, section_rows, shortcut_rows, source_options, sdk_rows):
        parity.extend(generate(s))
    parity.extend([
        route("UI.split-third", "UI-09", "Split", "Second chat in third column",
              "window/window_peer_menu.cpp:845", "history/view/history_view_chat_section.cpp:335",
              "check half-width layout, swap, close and profile coexistence"),
        route("UI.split-quick", "UI-09", "Split", "Open from quick chats",
              "extera/maw_quick_chats_bar.cpp:762", "history/view/history_view_chat_section.cpp:335",
              "check width guard, toast and retention of first draft"),
        route("UI.external-supporters", "F-10", "Optional branch", "Supporter arrows",
              "branch/docs/EXTERNAL_SUPPORTER_BADGES.md:1", "branch/extera/maw_external_supporters.h:1",
              "review source rights and consent, never displace verification", "review",
              "separate branch, opt-in only", "branch/tests/test_external_supporter_badges.cpp:1",
              "user|channel", "upstream Qt mock only, 8 render cases passed"),
    ])
    for row in parity:
        if row[0] == "MOD.extera_plugins":
            row[12] = "upstream synthetic hook test failed at line 193"
    progress(parity, project)
    tables = {
        "MIGRATION_MATRIX.tsv": (MIG_COLUMNS, sorted(migration)),
        "PARITY_MATRIX.tsv": (PARITY_COLUMNS, sorted(parity)),
        "docs/legacy/tl.tsv": (["schema", "kind", "name", "identifier", "result", "declaration",
                               "native_lexical_reference"], tl),
        "docs/legacy/sources.tsv": (["file", "git_blob", "lines"], source_manifest(s)),
        "docs/legacy/python.tsv": (["file", "git_blob", "lines", "import_reference", "status"],
                                   list(python_files(s))),
        "docs/legacy/labels.tsv": (["key", "lang.strings", "extera_lang.cpp", "status"], list(labels(s))),
    }
    manifest = project / "docs/mawgram.gitlinks"
    if manifest.exists():
        expected = manifest.read_text().splitlines()
        require(expected == [f"160000 commit {sha}\t{file}" for file, sha in s.links.items()],
                "Gitlinks differ from committed manifest")
    require(len(s.submodules()) == 38, "Submodule count changed")
    return tables


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path, help="Local baseline repository with main and branch objects")
    parser.add_argument("--project", type=Path, default=ROOT, help="Source of reviewed Rust migration rules")
    parser.add_argument("--check", action="store_true", help="Read-only comparison")
    args = parser.parse_args()
    tables = build(Snapshot(args.repo), args.project)
    outputs = {path: serialize(*table) for path, table in tables.items()}
    for path, data in outputs.items():
        dest = ROOT / path
        if args.check:
            require(dest.read_bytes() == data, "Stale inventory: " + path)
        else:
            dest.parent.mkdir(exist_ok=True, parents=True)
            dest.write_bytes(data)
        print(path, len(tables[path][1]))


if __name__ == "__main__":
    main()
