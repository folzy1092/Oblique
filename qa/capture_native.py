# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise an isolated lab build on a local graphics session. Standard library only."""

import argparse
import hashlib
import itertools
import json
import math
import os
from pathlib import Path, PureWindowsPath
import platform
import re
import struct
import subprocess
import tempfile

LAYOUTS = {
    "narrow": [490, 700],
    "small": [1280, 720],
    "scaled": [1280, 720],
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


WIZARD_STAGES = (
    "welcome", "source", "preview", "cancelled", "accepted-preview", "report",
    "imported", "reopened", "saved-report", "rollback", "rolled-back", "fresh-choice", "fresh",
)


def verify_wizard_frame(frame, index):
    """Check every transition and click on the seven-slot synthetic path."""
    stage = WIZARD_STAGES[index - 1]
    require(frame["file"] == f"{index:02d}-{stage}.png", "Unexpected wizard stage")
    selected = 7 if 6 <= index <= 10 else 1
    require(all(type(frame[k]) is int and frame[k] == selected for k in ("slots", "active")),
            "Unexpected synthetic roster or selection")
    click = frame["click"]
    if stage in ("imported", "fresh"):
        require(click is None, "Unexpected wizard click")
        return

    def coordinates(values, length):
        return (isinstance(values, list) and len(values) == length and
                all(type(v) in (float, int) and math.isfinite(v) for v in values))

    require(coordinates(click, 2), "Missing or invalid click")
    scale = frame["pixels_per_point"]
    require(all(0 <= value * scale < size for value, size in zip(click, frame["pixels"])),
            "Click outside capture")
    matches = 0
    # Space-only rows may have zero width. They are never click targets.
    tolerance = 0.5 / scale
    for bounds, clip in frame["text_bounds"]:
        require(coordinates(bounds, 4) and coordinates(clip, 4), "Invalid text geometry")
        x, y, right, bottom = bounds
        left, top, end, base = clip
        require(x <= right and y <= bottom and left <= end and top <= base,
                "Inverted text geometry")
        if (x < right and y < bottom and abs(click[0] - (x + right) / 2) < 0.001
                and abs(click[1] - (y + bottom) / 2) < 0.001):
            require(left <= click[0] <= end and top <= click[1] <= base
                    and min(x - left, y - top, end - right, base - bottom) >= -tolerance,
                    "Clipped wizard control")
            matches += 1
    require(matches == 1, "Missing or ambiguous wizard control")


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
    require(case.get("zoom", 1) == (0.75 if args[1] == "scaled" else 1), "Wrong test zoom")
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
        if wizard:
            verify_wizard_frame(frame, i)
    require(names == {p.name for p in folder.iterdir()}, "Unexpected evidence files")


def windows_temp(env):
    # GetTempPath for a non-system process considers TMP before TEMP.
    # Python considers TMPDIR first, then TEMP, then TMP. Keep the native
    # spelling, including DOS short names, when launching the Windows child.
    root = env.get("TMP") or env.get("TEMP")
    path = PureWindowsPath(root or "")
    require(path.is_absolute() and re.fullmatch("[a-zA-Z]:", path.drive)
            and ".." not in path.parts, "Expected a local Windows temp directory")
    return root


def capture_root():
    return Path(windows_temp(os.environ) if os.name == "nt" else tempfile.gettempdir())


def child_environment(sandbox, windows_root=None):
    # Keep OS and isolated display plumbing. Avoid forwarding CI tokens and session data.
    inherited = ("PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "LANG", "LC_ALL",
                 "DISPLAY", "XAUTHORITY", "LIBGL_ALWAYS_SOFTWARE", "LP_NUM_THREADS")
    env = {key: os.environ[key] for key in inherited if key in os.environ}
    if windows_root is not None and os.environ.get("GALLIUM_DRIVER") == "llvmpipe":
        env["GALLIUM_DRIVER"] = "llvmpipe"
    for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_RUNTIME_DIR",
                "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME"):
        env[key] = sandbox
    # CPython 3.13 creates Windows 0700 directories with an OWNER RIGHTS
    # grant. Let Rust create its two checked children under the OS root.
    for key in ("TMP", "TEMP", "TMPDIR"):
        env[key] = str(windows_root) if windows_root is not None else sandbox
    return env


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
    host_temp = capture_root()
    review = Path(tempfile.mkdtemp(prefix="oblique-review-", dir=host_temp)).resolve()
    index = {"target": target or "host-smoke", "binary_sha256": binary_hash, "runs": []}
    if os.name == "nt" and os.environ.get("GALLIUM_DRIVER") == "llvmpipe":
        index["requested_driver"] = "llvmpipe"
    for args in cases(opt.layout, opt.matrix):
        with tempfile.TemporaryDirectory(dir=review) as sandbox:
            env = child_environment(sandbox, host_temp if os.name == "nt" else None)
            output_root = review.parent if os.name == "nt" else Path(sandbox)
            result = subprocess.run([binary, "--lab-capture", *args], env=env, cwd=sandbox,
                                    stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                    check=True, timeout=150)
            summary = json.loads(result.stdout)
            name = summary["directory"]
            require(re.fullmatch("oblique-frames-[a-zA-Z0-9]+", name), "Invalid output path")
            folder = output_root / name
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
