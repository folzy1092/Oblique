# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise an isolated lab build on a local graphics session. Standard library only."""

import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import platform
import re
import struct
import subprocess
import tempfile

LAYOUTS = {
    "narrow": [490, 700],
    "small": [1280, 720],
    "normal": [1340, 820],
    "large": [1440, 900],
    "wide": [1920, 1080],
    "portrait": [1340, 1240],
}
ACCENTS = {"muted": [166, 151, 156], "warm": [206, 111, 66],
           "cool": [75, 137, 203], "saturated": [165, 35, 215]}
STATES = ("content", "empty", "loading", "offline", "error")
MODES = ("Glass + MD3E", "MD3E", "baseMD3", "Telegram")
NATIVE = {
    ("Windows", "amd64"): ("windows", "x86_64"),
    ("Darwin", "arm64"): ("macos", "aarch64"),
}


def cases(layout, matrix):
    yield "wizard", layout
    if matrix:
        for accent, accounts, state in itertools.product(ACCENTS, ("one", "seven"), STATES):
            yield "styles", layout, accent, accounts, "single", state
            if state in ("content", "error"):
                yield "styles", layout, accent, accounts, "split", state
    else:
        yield "styles", layout, "muted", "seven", "single", "content"
        yield "styles", layout, "cool", "one", "split", "content"


def require(test, message):
    if not test:
        raise ValueError(message)


def sha256(path):
    require(path.is_file() and not path.is_symlink(), "Expected a regular capture file")
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify(folder, summary, args, binary_hash, target):
    manifest = folder / "frames.json"
    require(sha256(manifest) == summary["manifest_sha256"], "Manifest hash mismatch")
    data = json.loads(manifest.read_bytes())
    require(data["synthetic"] is True and data["schema"] == 1, "Expected a synthetic run")
    require(data["binary_sha256"] == binary_hash, "Run came from a different executable")
    if target:
        require((data["os"], data["arch"]) == target, "Wrong architecture or OS")
    frames = data["frames"]
    wizard = args[0] == "wizard"
    expected = 13 if wizard else 8
    require(len(frames) == summary["count"] == expected, "Incomplete capture")
    case = data["case"]
    require(case["wizard"] == wizard and case["points"] == LAYOUTS[args[1]], "Wrong case")
    if not wizard:
        require(case["accent"] == ACCENTS[args[2]] and case["accounts"] == (7 if args[3] == "seven" else 1)
                and case["split"] == (args[4] == "split") and case["state"] == args[5],
                "Wrong profile, panes or state")
        require([(r["style"], r["dark"]) for r in frames] ==
                [(style, dark) for dark in (True, False) for style in MODES], "Missing style")
        if case["state"] == "content":
            require(len({r["sha256"] for r in frames}) == 8, "Identical conversation styles")
            wide = args[1] != "narrow"
            expected_hints = 2 if case["split"] and wide else 1
            for frame in frames:
                require(frame["composer_hints"] == expected_hints and
                        frame["profile_visible"] == (wide and not case["split"]),
                        "Missing composer or profile")
    names = {"frames.json"}
    for i, frame in enumerate(frames, 1):
        name = frame["file"]
        require(re.fullmatch(f"{i:02d}-[a-z-]+[0-9a-z-]*[.]png", name), "Bad frame name")
        names.add(name)
        file = folder / name
        require(sha256(file) == frame["sha256"], "Frame hash mismatch")
        with file.open("rb") as source:
            header = source.read(24)
        require(header[:16] == b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", "Expected PNG")
        size = list(struct.unpack(">II", header[16:]))
        scale = frame["pixels_per_point"]
        require(size == frame["pixels"] and 0.5 <= scale <= 4 and
                all(abs(p - round(q * scale)) <= 1 for p, q in zip(size, case["points"])),
                "Wrong physical dimensions")
        require(len(frame["text_bounds"]) >= 2, "Missing geometry")
    require(names == {p.name for p in folder.iterdir()}, "Unexpected evidence files")


def private_windows_sandbox(sandbox):
    """Set inheritance only on this newly created, empty test directory.

    Python 3.13's Windows 0700 includes OWNER RIGHTS rather than an explicit
    user SID. Oblique requires the latter on all profile objects.
    """
    script = r"""
    $ErrorActionPreference = "Stop"
    $dir = Get-Item -LiteralPath $env:OBLIQUE_NEW_SANDBOX
    if (!$dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-ChildItem -LiteralPath $dir.FullName -Force)) { throw "Invalid test directory" }
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner($user)
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $user, "FullControl", "ContainerInherit,ObjectInherit", "None", "Allow"))
    Set-Acl -LiteralPath $dir.FullName -AclObject $acl
    $actual = Get-Acl -LiteralPath $dir.FullName
    if (!$actual.AreAccessRulesProtected -or
        !$actual.GetOwner([Security.Principal.SecurityIdentifier]).Equals($user)) {
        throw "Test ACL not applied"
    }
    """
    system = Path(os.environ["SystemRoot"]) / "System32" / "WindowsPowerShell" / "v1.0"
    subprocess.run([system / "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                    script], check=True, env=dict(os.environ, OBLIQUE_NEW_SANDBOX=sandbox),
                   timeout=30, stdout=subprocess.DEVNULL)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--layout", choices=LAYOUTS, default="small")
    parser.add_argument("--matrix", action="store_true", help="461 frames at one layout and native DPI")
    parser.add_argument("--host-smoke", action="store_true", help="Mark the run as non-target smoke only")
    opt = parser.parse_args()
    target = None if opt.host_smoke else NATIVE.get((platform.system(), platform.machine().lower()))
    if target is None and not opt.host_smoke:
        parser.error("Use Windows x64 or macOS arm64 for target captures")
    binary = opt.binary.resolve(strict=True)
    binary_hash = sha256(binary)
    review = Path(tempfile.mkdtemp(prefix="oblique-review-")).resolve()
    index = {"target": target or "host-smoke", "binary_sha256": binary_hash, "runs": []}
    for args in cases(opt.layout, opt.matrix):
        with tempfile.TemporaryDirectory(dir=review) as sandbox:
            if os.name == "nt":
                private_windows_sandbox(sandbox)
            # Keep OS and isolated display plumbing. Avoid forwarding CI tokens and session data.
            inherited = ("PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "LANG", "LC_ALL",
                         "DISPLAY", "XAUTHORITY", "LIBGL_ALWAYS_SOFTWARE", "LP_NUM_THREADS")
            env = {key: os.environ[key] for key in inherited if key in os.environ}
            for key in ("TMP", "TEMP", "TMPDIR", "HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA",
                        "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME"):
                env[key] = sandbox
            result = subprocess.run([binary, "--lab-capture", *args], env=env, cwd=sandbox,
                                    stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                    check=True, timeout=150)
            summary = json.loads(result.stdout)
            name = summary["directory"]
            require(re.fullmatch("oblique-frames-[a-zA-Z0-9]+", name), "Invalid output path")
            folder = Path(sandbox) / name
            require(folder.is_dir() and not folder.is_symlink() and folder.resolve() == folder,
                    "Unsafe evidence directory")
            verify(folder, summary, args, binary_hash, target)
            summary["directory"] = "-".join(args)
            folder.rename(review / summary["directory"])
            index["runs"].append(summary)
    index["count"] = sum(run["count"] for run in index["runs"])
    with (review / "index.json").open("x", encoding="utf-8") as dest:
        json.dump(index, dest, indent=2)
    print(json.dumps({"directory": review.name, "count": index["count"]}))


if __name__ == "__main__":
    main()
