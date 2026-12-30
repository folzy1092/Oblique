#!/usr/bin/env python3
"""Synthetic, offline Linux X11 measurements. See docs/PERF_HARNESS.md."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep
from threading import Event

import PIL

from metrics import HZ, SUITES, process_tree, resource_metrics, schedule, summarize
from stand import HEIGHT, HISTORY, LAB, WIDTH, client, server


def identify(binary, manifest):
    """Hash the actual executable and reject stock binaries before spawning."""
    digest = sha256()
    required = {b"--lab", LAB.encode()}
    tail = b""
    with binary.open("rb") as stream:
        if stream.read(4) != b"\x7fELF":
            raise ValueError("Expected a Linux lab executable")
        stream.seek(0)
        while chunk := stream.read(1024 * 1024):
            digest.update(chunk)
            sample = tail + chunk
            required = {token for token in required if token not in sample}
            tail = sample[-64:]
    if required or not os.access(binary, os.X_OK):
        raise ValueError("Offline fixture markers or execute permission missing")
    info = {"artifact_sha256": digest.hexdigest(), "bytes": binary.stat().st_size,
            "profile": "unverified"}
    if manifest is not None:
        data = json.loads(manifest.read_text(encoding="utf-8"))
        fields = {"artifact_sha256", "inputs_sha256", "quality_sha256", "fixture_sha256"}
        if (not isinstance(data, dict) or set(data) != fields | {"sha", "profile"}
                or data["profile"] != "release"
                or not all(isinstance(v, str) for v in data.values())
                or not re.fullmatch("[0-9a-f]{40}", data["sha"])
                or not all(re.fullmatch("[0-9a-f]{64}", data[k]) for k in fields)
                or data["artifact_sha256"] != info["artifact_sha256"]):
            raise ValueError("Invalid or mismatched release manifest")
        info.update(data)
    return info


def validate_pair(a, b):
    if (a["profile"] != "release" or b["profile"] != "release"
            or a["artifact_sha256"] == b["artifact_sha256"]
            or any(a[k] != b[k] for k in ("quality_sha256", "fixture_sha256"))):
        raise ValueError("Need distinct release executables and identical workload declarations")


def sample(window, row, start):
    window.alive()
    try:
        data = process_tree(window.proc.pid)
        data["t"] -= start
        row["samples"].append(data)
    except (OSError, KeyError, IndexError, ValueError) as error:
        row["invalid_samples"].append({"t": monotonic() - start, "error": type(error).__name__})


def trace(window, row, seconds, smoke):
    """Issue wheel ticks on a fixed clock. Record misses instead of catch-up bursts."""
    scroll = row["case"] == "scroll"
    row["phase"] = "stabilize"
    sleep(0.5 if smoke else 30 if row["case"] == "steady" else 2)
    previous = window.digest(HISTORY)
    row["phase"] = "trace"
    events, changes = [], []
    row["wheel_events"] = events
    row["history_probes"] = changes
    stopped = Event()

    def wheel(start):
        # Keep the input clock independent of /proc walks and X11 readbacks.
        due = 0
        while due < seconds * 10:
            if stopped.wait(max(0, start + due / 10 - monotonic())):
                return
            elapsed = monotonic() - start
            tick = max(due, int(elapsed * 10))
            if tick >= seconds * 10:
                return
            # Three seconds toward older messages, then two toward newer.
            button = 4 if tick % 50 < 30 else 5
            events.append({"tick": tick, "t": elapsed, "button": button})
            window.xdo("click", "--delay", 0, button)
            due = tick + 1

    with ThreadPoolExecutor(max_workers=1) as worker:
        start = monotonic()
        inputs = worker.submit(wheel, start) if scroll else None
        try:
            for due in range(seconds + 1):
                sleep(max(0, start + due - monotonic()))
                if monotonic() - start >= due + 1:
                    continue
                sample(window, row, start)
                if scroll and due > 0:
                    current = window.digest(HISTORY)
                    changes.append({"t": monotonic() - start, "changed": previous != current})
                    previous = current
            if inputs is not None:
                inputs.result()
        finally:
            stopped.set()
    row["metrics"].update(resource_metrics(row["samples"]))
    if scroll:
        row["metrics"]["missed_wheel_ticks"] = seconds * 10 - len(events)
        row["metrics"]["changed_history_probes"] = sum(p["changed"] for p in changes)
        if row["metrics"]["changed_history_probes"] < 2:
            row["phase"] = "unconfirmed_scroll"
            raise RuntimeError("No verified scroll progress")
        if row["metrics"]["missed_wheel_ticks"]:
            row["phase"] = "input_schedule"
            raise RuntimeError("Missed input deadlines")
    if len(row["samples"]) != seconds + 1:
        row["phase"] = "resource_schedule"
        raise RuntimeError("Missing or invalid resource samples")


def calibrate(root, display, binaries, records):
    """One fresh home and cache per arm. Never share pixels or trial caches."""
    headings = {}
    for arm, binary in sorted(binaries.items()):
        row = records[arm] = dict(phase="spawn", metrics={}, outcome="failed")
        try:
            with client(root, None, display, binary, row) as window:
                headings[arm] = window.calibrate()
        except Exception as error:
            row["error"] = type(error).__name__
            raise
        row.update(phase="complete", outcome="ok")
    return headings


def run_trial(root, display, path, cache, plan, smoke, headings):
    case, block, pos, arm, duration = plan
    row = dict(case=case, block=block, position=pos, arm=arm, duration_s=duration,
               phase="spawn", outcome="ok", metrics={}, samples=[], invalid_samples=[])
    start = monotonic()
    try:
        row["cache_files_before"] = (sum(p.is_file() for p in cache.rglob("*"))
                                     if cache is not None else 0)
        with client(root, cache, display, path, row) as window:
            window.launch(headings)
            if duration:
                trace(window, row, duration, smoke)
            else:
                row["phase"] = "launch_resources"
                sample(window, row, window.start)
                if row["samples"]:
                    for key in ("rss_kib", "pss_kib", "processes", "threads", "fds"):
                        row["metrics"]["post_open_" + key] = row["samples"][0][key]
            if row["invalid_samples"]:
                raise RuntimeError("Incomplete process-tree sample")
            row["phase"] = "cleanup"
        row["phase"] = "complete"
    except (TimeoutError, subprocess.TimeoutExpired) as error:
        row.update(outcome="timeout", error=type(error).__name__)
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
        row.update(outcome="failed", error=type(error).__name__)
    row["elapsed_s"] = monotonic() - start
    return row


def metadata(suite, builds, display):
    def version(command, pattern):
        tools = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH") if k in os.environ}
        output = subprocess.check_output(command, env={**tools, **display, "LC_ALL": "C"},
                                         encoding="utf-8", timeout=5)
        return re.search(pattern, output)[1]

    def cgroup_limit(name):
        try:
            return (Path("/sys/fs/cgroup") / name).read_text().strip()
        except OSError:
            return None

    return dict(
        schema=1, at_utc=datetime.now(timezone.utc).isoformat(), suite=suite, builds=builds,
        host=dict(kernel=platform.release(), arch=platform.machine(), cpu_count=os.cpu_count(),
                  cpu_max=cgroup_limit("cpu.max"), memory_max=cgroup_limit("memory.max"),
                  cpu_affinity_count=len(os.sched_getaffinity(0)), ticks_per_second=HZ,
                  python=platform.python_version(), pillow=PIL.__version__,
                  xdotool=version(["xdotool", "version"], r"([\d.]+)"),
                  xserver=version(["xdpyinfo"], r"vendor release number:\s*(\d+)")),
        heading_protocol="per-arm calibration, exact source before click and target after click",
        display="private Xvfb 1920x1080x24 96 DPI", window=[WIDTH, HEIGHT],
        fixture="--lab offline, first slot, 10000 dialogs, 100000 messages in first chat",
        cache="fresh XDG directories per launch, only XDG_CACHE_HOME reused for warm traces",
        scope="synthetic X server probes only, no display timing or release verdict",
    )


def save(path, data):
    with path.open("x", encoding="utf-8") as stream:
        json.dump(data, stream, indent=2, sort_keys=True, allow_nan=False)
        stream.write("\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path, help="New private results directory")
    parser.add_argument("--suite", choices=SUITES, default="smoke")
    parser.add_argument("--candidate-build", type=Path)
    parser.add_argument("--reference", type=Path, help="Reviewed offline adapter ONLY")
    parser.add_argument("--reference-build", type=Path)
    args = parser.parse_args()
    if platform.system() != "Linux":
        parser.error("Linux X11 only")
    paired = args.reference is not None
    smoke = args.suite == "smoke"
    if paired != (args.reference_build is not None) or (paired and smoke):
        parser.error("Paired measurements require a reference build manifest and a full suite")
    if not smoke and args.candidate_build is None:
        parser.error("Full measurements require a candidate build manifest")
    binaries = {"B": args.candidate.resolve(strict=True)}
    builds = {"B": identify(binaries["B"], args.candidate_build)}
    if paired:
        binaries["A"] = args.reference.resolve(strict=True)
        builds["A"] = identify(binaries["A"], args.reference_build)
        validate_pair(builds["A"], builds["B"])
    out = args.output
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    rows = []
    primed = set()
    with TemporaryDirectory(prefix="oblique-perf-") as folder, \
            server(Path(folder)) as display, (out / "trials.jsonl").open("x") as log:
        save(out / "run.json", metadata(args.suite, builds, display))
        records = {}
        try:
            headings = calibrate(Path(folder), display, binaries, records)
        finally:
            save(out / "calibration.json", records)
        for plan in schedule(args.suite, paired):
            case, _, _, arm, _ = plan
            cache = Path(folder) / ("cache-" + arm) if smoke or case != "cold" else None
            row = run_trial(Path(folder), display, binaries[arm], cache, plan, smoke,
                            headings[arm])
            if case == ("cold" if smoke else "prime"):
                if row["outcome"] == "ok":
                    primed.add(arm)
            elif case != "cold" and arm not in primed:
                row["unprimed_cache"] = True
                if row["outcome"] == "ok":
                    row["outcome"] = "unprimed"
            log.write(json.dumps(row, allow_nan=False) + "\n")
            log.flush()
            print(f'{case} {arm} {row["block"]}.{row["position"]} '
                  f'{row["outcome"]} ({row["phase"]})', flush=True)
            rows.append(row)
    report = summarize(rows, paired)
    save(out / "summary.json", report)
    return int(report["failed_attempts"] != 0)


if __name__ == "__main__":
    raise SystemExit(main())
