"""Shared process and file checks. Subprocesses never run through a login shell."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def run(*command, cwd=ROOT):
    subprocess.run(command, check=True, cwd=cwd)


def output(*command, cwd=ROOT):
    return subprocess.check_output(command, cwd=cwd, encoding="utf-8").strip()


def digest(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def write_json(path, data):
    path.write_text(json.dumps(data, sort_keys=True, indent=2) + "\n", encoding="utf-8", newline="\n")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def check_executable(binary):
    """Reject a lab-enabled build. Never use a normal data directory for the probe."""
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ)
        for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_DATA_HOME",
                    "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TEMP", "TMP", "TMPDIR"):
            env[key] = home
        for flag in ("--lab", "--lab-wizard", "--lab-capture", "--lab-notify"):
            proc = subprocess.run([binary, flag], cwd=home, env=env, timeout=15,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            require(proc.returncode == 2, f"Distribution did not reject {flag}")
