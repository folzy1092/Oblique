"""Read-only structural index of the pinned MawGram source. Never opens a profile."""

from __future__ import annotations

import collections
import os
from pathlib import Path
import re
import subprocess

MAIN = "005e8da85278b1840fb67e38e31a21a6d253cd76"
ARROWS = "266d21cb19a2b61c7c6d47a53562ecb2e5007723"
SRC = "Telegram/SourceFiles/"
CONFIG = "extera/extera_config.cpp"
PRESETS = "extera/maw_presets_store.cpp"
SECTIONS = "settings/sections/settings_extera.cpp"
EXTENSIONS = (".h", ".cpp", ".c", ".mm", ".m")
RAW_DOCS = (
    "AGENTS.md", "README.md", "README.en.md", "LICENSE", "LEGAL",
    ".gitmodules", "CMakeLists.txt", "Telegram/CMakeLists.txt", "Telegram/build/version",
    "docs/MAWGRAM_CODE_MAP.md", "docs/MAW_REBRAND_PLAN.md", "docs/sdk/desktop-sdk.md",
    "memory_optimization_report.md", "install.sh",
)
ROOT = Path(__file__).resolve().parents[2]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def lineno(text, offset):
    return text.count("\n", 0, offset) + 1


def ref(path, number):
    return f"{path}:{number}"


def lineof(text, pattern, path):
    m = re.search(pattern, text, re.MULTILINE)
    require(m is not None, f"Missing source landmark in {path}")
    return ref(path, lineno(text, m.start()))


class Snapshot:
    """Select immutable objects from two explicit commits, bypassing the checkout."""

    def __init__(self, repo):
        self.repo = Path(repo).resolve(strict=True)
        require(self.git("merge-base", MAIN, ARROWS).decode().strip() == MAIN,
                "Unexpected feature branch base")
        self.files = {}
        self.links = {}
        for line in self.git("ls-tree", "-rz", MAIN).split(b"\0"):
            if not line:
                continue
            meta, raw_name = line.split(b"\t", 1)
            mode, kind, sha = meta.decode().split()
            name = raw_name.decode()
            if kind == "commit":
                self.links[name] = sha
            elif mode in ("100644", "100755"):
                self.files[name] = sha
        paths = [
            p for p in self.files
            if p in RAW_DOCS or p.startswith(("docs/audits/", ".github/workflows/", "tests/"))
            or p == "Telegram/Resources/langs/lang.strings"
            or (p.startswith(SRC)
                and p.endswith((*EXTENSIONS, ".tl", ".py"))
                and "/tgws_lib/" not in p and not p.endswith("maw_api_credentials.h"))
        ]
        require(all(p in paths for p in RAW_DOCS), "Required source document missing")
        objects = self.read_blobs([self.files[p] for p in paths])
        self.texts = {p.removeprefix(SRC): data for p, data in zip(paths, objects)}
        self.code = {
            p: text for p, text in self.texts.items()
            if p.endswith(EXTENSIONS) and not p.startswith(("tests/", "test/"))
            and "/tests/" not in p
        }
        self.arrows = {
            p: self.git("show", f"{ARROWS}:{p}").decode()
            for p in (
                SRC + CONFIG, SRC + SECTIONS, SRC + "extera/maw_external_supporters.h",
                "tests/test_external_supporter_badges.cpp", "docs/EXTERNAL_SUPPORTER_BADGES.md"
            )
        }
        self.py = {
            p: text for p, text in self.texts.items()
            if p.startswith(("extera/python/", "extera/tgws/")) and p.endswith(".py")
        }

    def git(self, *args, data=None):
        # Ignore replacement refs when indexing content and do not allow a partial
        # clone to fetch absent objects. Read-only object commands only.
        env = dict(os.environ, GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1",
                   GIT_TERMINAL_PROMPT="0", GIT_ALLOW_PROTOCOL="")
        return subprocess.run(
            ["git", "--no-pager", "-C", str(self.repo), *args], env=env, check=True,
            input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ).stdout

    def read_blobs(self, ids):
        import io
        raw = self.git("cat-file", "--batch", data=("\n".join(ids) + "\n").encode())
        fp = io.BytesIO(raw)
        for sha in ids:
            header = fp.readline().decode().strip().split()
            require(len(header) == 3 and header[:2] == [sha, "blob"], "Missing pinned blob")
            data = fp.read(int(header[2]))
            require(fp.read(1) == b"\n", "Truncated pinned blob")
            yield data.decode("utf-8-sig", errors="replace")

    def locate(self, path, pattern):
        return lineof(self.texts[path], pattern, path)

    def docs(self):
        return [
            [p, self.files[p], str(len(self.texts[p].splitlines()))]
            for p in sorted(self.files)
            if p in RAW_DOCS or p.startswith(("docs/audits/", ".github/workflows/", "tests/"))
        ]

    def submodules(self):
        manifest = re.findall(
            r'\n\s*path = (\S+)\s+url = (https://github\.com/[\w.-]+/[\w.-]+)',
            self.texts[".gitmodules"],
        )
        require(set(self.links) == set(dict(manifest)), "Submodule manifest differs from tree")
        return [[p, self.links[p], url] for p, url in sorted(manifest)]


def tl_rows(source):
    """Inventory exact TL constructors and methods with lexical native references."""
    symbol = re.compile(r"\b(?:MTP[A-Za-z0-9_]+|mtpc_[A-Za-z0-9_]+)\b")
    refs = collections.defaultdict(set)
    for path, cpp in source.code.items():
        for token in set(symbol.findall(cpp)):
            refs[token].add(path)

    def find(candidate_names):
        candidates = {(path, token) for token in candidate_names for path in refs[token]}
        if not candidates:
            return "-"
        path, token = min(candidates, key=lambda v: (not v[0].endswith(".cpp"), v))
        return source.locate(path, rf"\b{re.escape(token)}\b")

    require(source.texts["mtproto/scheme/api.tl"] == source.texts["extera/python/tl/api.tl"],
            "Python schema has diverged")
    for schema in ("api", "mtproto"):
        path = "mtproto/scheme/" + schema + ".tl"
        category = "constructor"
        for i, line in enumerate(source.texts[path].splitlines(), 1):
            line = line.partition("//")[0].strip()
            if not line:
                continue
            if line in ("---types---", "---functions---"):
                category = "method" if line == "---functions---" else "constructor"
                continue
            m = re.fullmatch(r"([\w.]+)(?:#([0-9a-fA-F]+))?\s+.*?=\s+([^;]+);", line)
            require(m, f"Unrecognized TL declaration {path}:{i}")
            name, ident, result = m.groups()
            namespace, _, short = name.rpartition(".")
            suffix = (namespace + "_" if namespace else "") + short
            upper = suffix[:-len(short)] + short[0].upper() + short[1:]
            tokens = ["MTP" + upper] if category == "method" else [
                "MTP_" + suffix, "MTPD" + suffix, "mtpc_" + suffix
            ]
            yield [
                schema, category, name, ident or "-", result, ref(path, i),
                find(tokens),
            ]


def source_manifest(source):
    docs = source.docs()
    require(len([d for d in docs if d[0].startswith("docs/audits/")]) == 17, "Audit count")
    return docs
