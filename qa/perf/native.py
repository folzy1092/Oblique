#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Opt-in CPU and RAM trace of the built-in offline lab. See docs/NATIVE_PERF.md."""

import argparse
from collections import Counter, defaultdict
from contextlib import contextmanager
import hashlib
import json
import mmap
import os
from pathlib import Path, PureWindowsPath
import re
import secrets
import shutil
from statistics import mean, variance
import struct
import subprocess
import sys
import tempfile
from time import monotonic_ns, sleep

from native_counters import MAC, WINDOWS, counters

ROOT = Path(__file__).resolve().parents[2]
SECOND = 1_000_000_000
# (warm-up, observed interval), in seconds. Scroll and effects are manual.
SUITES = {"smoke": (5, 5), "idle": (30, 60), "steady": (30, 600),
          "minimized": (30, 600), "scroll": (30, 60), "effects": (30, 60),
          "interaction": (30, 60)}


class PreflightError(ValueError):
    """Fixed CLI diagnostics only. Never include paths or underlying errors."""


def identify(binary, target):
    """Catch an accidental production, wrong-architecture or foreign build."""
    if (not binary.is_file() or binary.resolve() != binary or binary.is_symlink()
            or not os.access(binary, os.X_OK)):
        raise PreflightError("Missing or unsafe native release executable.")
    with binary.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as image:
        if target == MAC:
            magic, arch, _, kind = struct.unpack_from("<4I", image)
            native = (magic, arch, kind) == (0xFEEDFACF, 0x0100000C, 2)
        elif target == WINDOWS:
            pe = struct.unpack_from("<I", image, 60)[0]
            # Require an executable image, exclude DLLs.
            native = (image[:2] == b"MZ" and image[pe:pe+6] == b"PE\0\0\x64\x86"
                      and image[pe+24:pe+26] == b"\x0b\x02"
                      and struct.unpack_from("<H", image, pe + 22)[0] & 0x2002 == 2)
        else:
            raise ValueError("Unsupported target")
        if not native:
            raise PreflightError("Unexpected native executable format or architecture.")
        # Optimized argument comparisons need not retain the literal flag.
        if image.find(b"oblique-qa-v1 --lab") < 0:
            raise PreflightError("Missing lab marker. Rebuild with --features lab.")
        return {"artifact_sha256": hashlib.sha256(image).hexdigest(), "artifact_bytes": len(image)}


def temp_parent():
    if os.name != "nt":
        return Path(tempfile.gettempdir()).resolve()
    # Preserve native GetTempPath order and DOS spelling. Reject UNC and
    # device namespaces. The lab checks local-drive and private ACL policy.
    path = PureWindowsPath(os.environ.get("TMP") or os.environ.get("TEMP") or "")
    if not path.is_absolute() or not re.fullmatch("[A-Za-z]:", path.drive) or ".." in path.parts:
        raise ValueError("Private local temp directory required")
    return Path(path)


def requested_driver():
    # Match the Windows capture step without accepting arbitrary Mesa overrides.
    if os.name == "nt" and os.environ.get("GALLIUM_DRIVER") == "llvmpipe":
        return "llvmpipe"
    return None


def environment(home):
    env = {key: str(home) for key in (
        "HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TMP", "TEMP", "TMPDIR",
        "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME")}
    if os.name == "nt":
        root = os.environ.get("SYSTEMROOT")
        if not root:
            raise ValueError("Windows system directory unavailable")
        env["SYSTEMROOT"] = env["WINDIR"] = root
        if driver := requested_driver():
            env["GALLIUM_DRIVER"] = driver
            if (os.environ.get("GITHUB_ACTIONS") == "true"
                    and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"):
                # Only disposable hosted runners clean the separate Rust
                # profile after forced termination. Match the capture child.
                for key in ("TMP", "TEMP", "TMPDIR"):
                    env[key] = str(temp_parent())
    return env


@contextmanager
def lab(binary):
    home = temp_parent() / ("oblique-lab-" + secrets.token_hex(16))
    # On Windows use ordinary inherited ACLs from the private OS temp root.
    # CPython 3.13's 0700 directory adds an unsupported OWNER RIGHTS grant.
    home.mkdir(mode=0o777 if os.name == "nt" else 0o700)
    try:
        isolation = ({"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
                     if os.name == "nt" else {"start_new_session": True})
        proc = subprocess.Popen([binary, "--lab"], cwd=home, env=environment(home),
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, **isolation)
        try:
            yield proc
            if proc.poll() is not None:
                raise ChildProcessError("Early exit")
        finally:
            # Never signal a PID discovered by enumeration or close another app.
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
                    raise
    finally:
        shutil.rmtree(home)


def interval(previous, current, dt_ns):
    if previous.keys() != current.keys():
        return {"error": "tree_changed"}
    deltas = [value - previous[key] for key, value in current.items()]
    if dt_ns <= 0 or min(deltas) < 0:
        return {"error": "counter_reset"}
    cpu_ns = sum(deltas)
    return dict(cpu_ns=cpu_ns, interval_ns=dt_ns, cpu_one_core_pct=100 * cpu_ns / dt_ns)


def trace(proc, backend, warmup, seconds, log, rows):
    """Use a fixed clock. Preserve missed ticks and incomplete intervals."""
    start = monotonic_ns()
    previous = None
    for tick in range(1, warmup + seconds + 1):
        sleep(max(0, (start + tick * SECOND - monotonic_ns()) / SECOND))
        if tick == warmup:
            previous = None
            print("Measurement starts now.", flush=True)
        before = monotonic_ns() - start
        row = dict(tick=tick, phase="warmup" if tick < warmup else "measure", t_ns=before)
        if proc.poll() is not None:
            raise ChildProcessError("Early exit")
        if before >= (tick + 1) * SECOND:
            row["error"] = "missed_tick"
            previous = None
        else:
            try:
                times, totals = backend.snapshot(proc.pid)
            except (OSError, ValueError):
                row["error"] = "unavailable"
                previous = None
            else:
                if proc.poll() is not None:
                    raise ChildProcessError("Early exit")
                after = monotonic_ns() - start
                mid = (before + after) // 2
                row.update(totals, t_ns=mid, sample_ns=after - before)
                if after >= (tick + 1) * SECOND:
                    row["error"] = "sample_overrun"
                    previous = None
                else:
                    if previous is not None:
                        row.update(interval(previous[0], times, mid - previous[1]))
                    previous = times, mid
        log.write(json.dumps(row, allow_nan=False) + "\n")
        log.flush()
        rows.append(row)


def distribution(values):
    ordered = sorted(values)
    n = len(ordered)
    return dict(n=n, mean=mean(ordered), peak=ordered[-1],
                sample_variance=variance(ordered) if n > 1 else None,
                **{f"p{p}": ordered[(p * n - 1) // 100] for p in (50, 95, 99)})


def summarize(rows, seconds, status):
    issues = Counter(r["error"] for r in rows if "error" in r)
    metrics = defaultdict(list)
    measured_ns = cpu_ns = 0
    for row in rows:
        if row["phase"] == "measure":
            for key, value in row.items():
                if key.endswith("_bytes") or key in ("cpu_one_core_pct", "processes"):
                    metrics[key].append(value)
            cpu_ns += row.get("cpu_ns", 0)
            measured_ns += row.get("interval_ns", 0)
    full = len(metrics.get("cpu_one_core_pct", [])) == seconds
    if status == "complete" and (issues or not full):
        status = "incomplete"
    return dict(outcome=status, verdict="inconclusive", issues=dict(issues),
                covered_ns=measured_ns,
                cpu_one_core_pct=100 * cpu_ns / measured_ns if full else None,
                metrics={key: distribution(values) for key, values in metrics.items()})


def save(path, data):
    with path.open("x", encoding="utf-8") as dest:
        json.dump(data, dest, indent=2, sort_keys=True, allow_nan=False)
        dest.write("\n")


def run(backend, sha, suite, trial):
    warmup, seconds = SUITES[suite]
    name = "oblique.exe" if backend.target == WINDOWS else "oblique"
    binary = ROOT / "target" / backend.target / "release" / name
    try:
        info = identify(binary, backend.target)
    except PreflightError:
        raise
    except (OSError, ValueError, struct.error):
        raise PreflightError("Cannot read the native release executable or its header.") from None
    if driver := requested_driver():
        info["requested_driver"] = driver
    try:
        with (ROOT / "Cargo.lock").open("rb") as lock:
            info["lock_sha256"] = hashlib.file_digest(lock, "sha256").hexdigest()
    except OSError:
        raise PreflightError("Cannot read Cargo.lock.") from None
    private = ROOT / "private"
    private.mkdir(mode=0o700, exist_ok=True)
    if private.resolve() != private or private.is_symlink():
        raise ValueError("Unsafe output parent")
    out = private / f"native-{suite}-{trial:03d}"
    out.mkdir(mode=0o700, exist_ok=False)
    save(out / "run.json", dict(
        schema=1, target=backend.target, declared_source_sha=sha, trial=trial,
        requested_suite=suite, warmup_s=warmup, duration_s=seconds, sample_hz=1,
        python=list(sys.version_info[:3]), profile="release-lab", fixture="offline-10k-100k",
        cpu_tick_ns=[backend.numer, backend.denom], cpu_count=os.cpu_count(),
        os_build=backend.os_build,
        apple_m5_family=getattr(backend, "m5_family", None),
        physical_device_verified=False, workload_verified=False, **info))
    rows = []
    status = "complete"
    proc = None
    with (out / "samples.jsonl").open("x", encoding="utf-8") as log:
        try:
            with lab(binary) as proc:
                print(f"Lab running. Warm-up lasts {warmup} s. Measurement lasts {seconds} s.",
                      flush=True)
                trace(proc, backend, warmup, seconds, log, rows)
        except KeyboardInterrupt:
            status = "interrupted"
        except ChildProcessError:
            status = "early_exit"
        except (OSError, ValueError, subprocess.SubprocessError):
            status = "failed"
    report = summarize(rows, seconds, status)
    if status == "early_exit" and proc is not None and type(proc.returncode) is int:
        report["exit_code"] = proc.returncode
    save(out / "summary.json", report)
    preview = {key: report[key] for key in ("outcome", "verdict", "cpu_one_core_pct")}
    if "exit_code" in report:
        preview["exit_code"] = report["exit_code"]
    if driver:
        preview["requested_driver"] = driver
    for key, data in report["metrics"].items():
        if key.endswith("_bytes") and key.startswith("tree_"):
            for stat in ("mean", "peak"):
                preview[f"{stat}_{key[:-6]}_mib"] = round(data[stat] / 2**20, 2)
    print(json.dumps(preview, allow_nan=False))
    return int(report["outcome"] != "complete")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False, exit_on_error=False)
    parser.add_argument("--sha", required=True, help="Source commit of the reviewed clean build")
    parser.add_argument("--suite", choices=SUITES, required=True)
    parser.add_argument("--trial", type=int, required=True, help="New trial number, 1 to 999")
    try:
        args, unknown = parser.parse_known_args()
    except argparse.ArgumentError:
        parser.error("Invalid option value")
    if unknown:
        parser.error("Unexpected arguments")
    if not re.fullmatch("[a-f0-9]{40}", args.sha) or not 1 <= args.trial <= 999:
        parser.error("Expected a full lowercase commit hash and a trial from 1 to 999")
    try:
        backend = counters()
    except (AttributeError, OSError, ValueError):
        parser.error("Native counters unavailable. Requires macOS arm64 or Windows x64 Python.")
    try:
        return run(backend, args.sha, args.suite, args.trial)
    except PreflightError as error:
        parser.error(str(error))
    except FileExistsError:
        parser.error("Results already exist. Use a new trial number.")
    except (OSError, ValueError, struct.error):
        parser.error("Cannot write results. Check the private output directory.")


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        raise SystemExit(130) from None
