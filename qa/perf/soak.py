"""PERF-07. Offline transitions on an isolated display, never a release benchmark."""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from metrics import distribution, process_tree, resource_metrics
from stand import HEADING, ROW_ONE, ROW_TWO, client, server
from x11 import calibrate, identify

# The search icon in the header changes background while the field is open.
SEARCH = (953, 60, 980, 81)


def drive(window, row, duration, switches, progress, headings):
    window.launch(headings, settle=True)
    sleep(0.8)
    original, second = headings
    window.open_chat(ROW_TWO, original, second)
    sleep(0.5)
    window.open_chat(ROW_ONE, second, original)
    start = monotonic()
    samples = row["samples"]
    other = []
    for n in range(switches):
        sleep(max(0, start + duration * n / switches - monotonic()))
        if n % 10 == 0:
            row["phase"] = "sample"
            sample = process_tree(window.proc.pid)
            sample["t"] -= start
            sample["switches"] = n
            samples.append(sample)
            print(json.dumps(sample), file=progress, flush=True)
        row["phase"] = "select"
        coords, previous, target = ((ROW_TWO, original, second) if n % 2 == 0 else
                                    (ROW_ONE, second, original))
        if window.digest(HEADING) == target:
            raise RuntimeError("Unexpected prior dialog")
        other.append(window.open_chat(coords, previous, target))
        row["switches"] += 1
        if n % 10 == 9:
            row["phase"] = "search"
            sleep(0.35)
            prior = window.digest(SEARCH)
            window.xdo("key", "--delay", 90, "ctrl+f")
            window.await_frame(lambda: window.digest(SEARCH) != prior)
            row["phase"] = "dismiss"
            window.xdo("key", "--delay", 90, "Escape")
            window.await_frame(lambda: window.digest(SEARCH) == prior)
            row["search_cycles"] += 1
    sleep(max(0, start + duration - monotonic()))
    sample = process_tree(window.proc.pid)
    sample["t"] -= start
    sample["switches"] = switches
    samples.append(sample)
    row["resources"] = resource_metrics(samples)
    row["click_to_heading_ms"] = distribution(other)
    row["phase"] = "complete"


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("binary", type=Path)
    args.add_argument("output", type=Path)
    args.add_argument("--preflight", action="store_true", help="Only check two complete cycles")
    opt = args.parse_args()
    binary = opt.binary.resolve(strict=True)
    info = identify(binary, None)
    opt.output.mkdir(mode=0o700, parents=True, exist_ok=False)
    row = dict(artifact=info, started=datetime.now(timezone.utc).isoformat(),
               phase="setup", metrics={}, samples=[], switches=0, search_cycles=0,
               preflight=opt.preflight, verdict="inconclusive", finished=False)
    try:
        with TemporaryDirectory() as tmp, (opt.output / "samples.jsonl").open("x") as progress:
            root = Path(tmp)
            with server(root) as display:
                row["calibration"] = {}
                headings = calibrate(root, display, {"B": binary}, row["calibration"])
                with client(root, None, display, binary, row) as window:
                    drive(window, row, 20 if opt.preflight else 1800,
                          20 if opt.preflight else 1000, progress, headings["B"])
        row["finished"] = True
    except Exception as error:
        row["error"] = type(error).__name__
        raise
    finally:
        with (opt.output / "report.json").open("x") as report:
            json.dump(row, report, indent=2)


if __name__ == "__main__":
    main()
