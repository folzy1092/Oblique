"""PERF-00/01/05/09. Public output is numerical data about synthetic runs only."""
from collections import Counter, defaultdict
from math import ceil
import os
from pathlib import Path
from statistics import mean, variance
import subprocess
from time import monotonic

SUITES = ("smoke", "launch", "scroll", "idle", "steady", "all")
HZ = os.sysconf("SC_CLK_TCK")


def schedule(suite, paired):
    """Yield scenario, block, position, arm and trace duration in seconds."""
    if suite == "smoke":
        if paired:
            raise ValueError("A smoke check has no comparison arm")
        for case in ("cold", "warm", "scroll", "idle"):
            yield case, 1, 1, "B", 3 if case in ("scroll", "idle") else 0
        return
    if suite not in SUITES:
        raise ValueError("Unknown suite")
    arms = "ABBA" if paired else "BB"
    if suite in ("launch", "all"):
        for block in range(1, 11):
            for pos, arm in enumerate(arms, 1):
                yield "cold", block, pos, arm, 0
    # An explicitly recorded launch primes each arm's private XDG cache.
    for arm in sorted(set(arms)):
        yield "prime", 0, 0, arm, 0
    for case, blocks, duration in (
        ("warm", 10, 0), ("scroll", 5, 60), ("idle", 5, 60), ("steady", 1, 600)
    ):
        group = "launch" if case == "warm" else case
        if suite == group or (suite == "all" and case != "steady"):
            for block in range(1, blocks + 1):
                for pos, arm in enumerate(arms, 1):
                    yield case, block, pos, arm, duration


def snapshot_parents():
    # /proc/PID/task/TID/children is optional even with Linux procfs mounted.
    # Ask procps for numeric ancestry only, never commands or environment data.
    children = defaultdict(list)
    raw = subprocess.check_output(["ps", "-e", "-o", "pid=,ppid="], timeout=3,
                                  env={"LC_ALL": "C", "PATH": os.environ["PATH"]})
    for line in raw.splitlines():
        pid, parent = map(int, line.split())
        children[parent].append(pid)
    return children


def process_tree(root, proc=Path("/proc"), ancestry=None):
    """Sample all live descendants, even children of non-leader threads.

    Never fall back to a misleading zero PSS or a partial tree. Reaping races
    and inaccessible rollups invalidate the sample and the caller records it.
    """
    start = monotonic()
    if ancestry is None:
        ancestry = snapshot_parents()
    seen = set()
    todo = [(root, None)]
    rss = pss = ticks = threads = fds = 0
    while todo:
        pid, parent = todo.pop()
        if pid in seen:
            continue
        seen.add(pid)
        folder = proc / str(pid)
        # comm can contain spaces and ')'. Index 0 after the delimiter is field 3.
        stat = (folder / "stat").read_bytes().rsplit(b") ", 1)[1].split()
        if parent is not None and int(stat[1]) != parent:
            raise ProcessLookupError("Descendant changed parent")
        # Fields 14..17 include user/system for live processes and waited children.
        ticks += sum(map(int, stat[11:15]))
        threads += int(stat[17])
        fds += sum(1 for _ in (folder / "fd").iterdir())
        memory = {}
        for line in (folder / "smaps_rollup").read_text().splitlines():
            if line.startswith(("Rss:", "Pss:")):
                name, amount, units = line.split()
                if units != "kB":
                    raise ValueError("Unexpected smaps units")
                memory[name] = int(amount)
        rss += memory["Rss:"]
        pss += memory["Pss:"]
        todo.extend((child, pid) for child in ancestry.get(pid, ()))
    end = monotonic()
    return dict(t=(start + end) / 2, sample_ms=(end - start) * 1000,
                ticks=ticks, rss_kib=rss, pss_kib=pss, processes=len(seen),
                threads=threads, fds=fds)


def resource_metrics(samples):
    """Aggregate the trace window. 100% CPU means one fully occupied core."""
    if len(samples) < 2:
        raise ValueError("At least two resource samples required")
    first, last = samples[0], samples[-1]
    elapsed = last["t"] - first["t"]
    if elapsed <= 0 or any(a["ticks"] > b["ticks"] for a, b in zip(samples, samples[1:])):
        raise ValueError("Invalid resource counters")
    return {
        "observed_s": elapsed,
        "cpu_one_core_pct": 100 * (last["ticks"] - first["ticks"]) / (HZ * elapsed),
        **{f"peak_{key}": max(s[key] for s in samples)
           for key in ("rss_kib", "pss_kib", "threads", "fds", "processes")},
        **{f"mean_{key}": mean(s[key] for s in samples) for key in ("rss_kib", "pss_kib")},
    }


def distribution(values):
    ordered = sorted(values)
    n = len(ordered)
    return dict(n=n, mean=mean(ordered),
                sample_variance=variance(ordered) if n > 1 else None,
                **{f"p{p}": ordered[ceil(n * p / 100) - 1] for p in (50, 95, 99)})


def summarize(rows, paired):
    """Include all outcomes. Compare block means only for intact ABBA blocks."""
    groups = defaultdict(list)
    blocks = defaultdict(list)
    for row in rows:
        groups[(row["case"], row["arm"])].append(row)
        if paired and row["case"] != "prime":
            blocks[(row["case"], row["block"])].append(row)
    result = {}
    for (case, arm), trials in groups.items():
        metrics = defaultdict(list)
        for trial in trials:
            for key, number in trial["metrics"].items():
                metrics[key].append(number)
        result.setdefault(case, {})[arm] = {
            "attempts": len(trials),
            "outcomes": dict(Counter(t["outcome"] for t in trials)),
            "metrics": {key: distribution(values) for key, values in metrics.items()},
        }
    deltas = defaultdict(lambda: defaultdict(list))
    excluded = defaultdict(list)
    for (case, block), trials in blocks.items():
        if ([t["arm"] for t in trials] != list("ABBA")
                or [t["position"] for t in trials] != [1, 2, 3, 4]
                or any(t["outcome"] != "ok" for t in trials)):
            excluded[case].append(block)
            continue
        a1, b1, b2, a2 = [t["metrics"] for t in trials]
        for key in a1.keys() & b1.keys() & b2.keys() & a2.keys():
            deltas[case][key].append((b1[key] + b2[key] - a1[key] - a2[key]) / 2)
    return {
        "verdict": "inconclusive",
        "failed_attempts": sum(t["outcome"] != "ok" for t in rows),
        "by_case": result,
        "incomplete_abba_blocks": dict(excluded),
        "paired_B_minus_A": {case: {k: distribution(v) for k, v in metrics.items()}
                             for case, metrics in deltas.items()},
    }
