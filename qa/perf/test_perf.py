"""Run with python3 -m unittest discover -s qa/perf -v."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from metrics import HZ, distribution, process_tree, resource_metrics, schedule, summarize
from stand import LAB, environment, server
from x11 import identify, run_trial, validate_pair


class Protocol(unittest.TestCase):
    def test_repetitions_and_order(self):
        paired = list(schedule("all", True))
        for case, blocks, duration in (("cold", 10, 0), ("warm", 10, 0),
                                       ("scroll", 5, 60), ("idle", 5, 60)):
            trials = [p for p in paired if p[0] == case]
            self.assertEqual(len(trials), blocks * 4)
            for block in range(1, blocks + 1):
                self.assertEqual([p[2:] for p in trials if p[1] == block],
                                 [(i, arm, duration) for i, arm in enumerate("ABBA", 1)])
        self.assertEqual([p[3] for p in paired if p[0] == "prime"], ["A", "B"])
        self.assertEqual(len(list(schedule("launch", False))), 41)
        self.assertEqual([p[4] for p in schedule("steady", True) if p[0] == "steady"],
                         [600] * 4)
        with self.assertRaises(ValueError):
            list(schedule("smoke", True))

    def test_nearest_rank_and_outlier_retention(self):
        data = distribution(list(range(1, 20)) + [2000])
        self.assertEqual([data[k] for k in ("p50", "p95", "p99")], [10, 19, 2000])
        self.assertGreater(data["sample_variance"], 0)
        self.assertIsNone(distribution([2])["sample_variance"])

    def test_failure_keeps_raw_metric_but_excludes_incomplete_pair(self):
        rows = [dict(case="warm", block=block, position=i, arm=arm, outcome="ok",
                     metrics={"ms": n})
                for block in (1, 2)
                for i, (arm, n) in enumerate(zip("ABBA", [12, 18, 20, 16]), 1)]
        rows[5].update(outcome="timeout", metrics={"ms": 999})
        report = summarize(rows, True)
        self.assertEqual(report["by_case"]["warm"]["B"]["metrics"]["ms"]["p99"], 999)
        self.assertEqual(report["incomplete_abba_blocks"], {"warm": [2]})
        self.assertEqual(report["failed_attempts"], 1)
        self.assertEqual(report["paired_B_minus_A"]["warm"]["ms"]["mean"], 5)
        self.assertEqual(report["verdict"], "inconclusive")

    def test_timeout_redacts_exception_text(self):
        with patch("x11.client", side_effect=TimeoutError("private detail")):
            row = run_trial(None, None, None, None, ("cold", 1, 1, "B", 0), True)
        self.assertEqual(row["outcome"], "timeout")
        self.assertNotIn("private detail", json.dumps(row))

    def test_single_core_cpu_convention(self):
        samples = [dict(t=i, ticks=i * 2 * HZ, rss_kib=12 + i, pss_kib=10,
                        threads=3, fds=8, processes=2) for i in range(2)]
        result = resource_metrics(samples)
        self.assertEqual(result["cpu_one_core_pct"], 200)
        self.assertEqual(result["peak_rss_kib"], 13)
        self.assertEqual(result["mean_rss_kib"], 12.5)
        samples[1]["ticks"] = -1
        with self.assertRaises(ValueError):
            resource_metrics(samples)


class Isolation(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_profile_and_environment_are_private(self):
        with patch.dict(os.environ, {"PROXY_TOKEN": "private", "DISPLAY": ":1",
                                     "WAYLAND_DISPLAY": "wayland-0", "XAUTHORITY": "/dummy"}):
            env = environment(self.root, self.root / "cache")
        for key in ("PROXY_TOKEN", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"):
            self.assertNotIn(key, env)
        for key in ("HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR", "XDG_CACHE_HOME", "TMPDIR"):
            self.assertTrue(Path(env[key]).is_relative_to(self.root))
            self.assertEqual(Path(env[key]).stat().st_mode & 0o077, 0)

    def test_manifest_and_marker_gate(self):
        binary = self.root / "fixture"
        manifest = self.root / "release.json"
        binary.write_bytes(b"\x7fELF--lab")
        binary.chmod(0o700)
        with self.assertRaises(ValueError):
            identify(binary, None)
        binary.write_bytes(binary.read_bytes() + LAB.encode())
        info = identify(binary, None)
        fields = dict(artifact_sha256=info["artifact_sha256"], sha="1" * 40,
                      profile="release", inputs_sha256="2" * 64,
                      fixture_sha256="a" * 64, quality_sha256="b" * 64)
        manifest.write_text(json.dumps(fields))
        b = identify(binary, manifest)
        a = b | {"artifact_sha256": "e" * 64}
        validate_pair(a, b)
        for invalid in (b, a | {"fixture_sha256": "c" * 64},
                        a | {"quality_sha256": "d" * 64}, a | {"profile": "debug"}):
            with self.assertRaises(ValueError):
                validate_pair(invalid, b)
        for invalid in (fields | {"profile": "debug"}, fields | {"extra": "unexpected"},
                        fields | {"artifact_sha256": "0" * 64}):
            manifest.write_text(json.dumps(invalid))
            with self.assertRaises(ValueError):
                identify(binary, manifest)

    def test_recursive_tree_and_missing_pss(self):
        for pid, parent in ((3, 1), (4, 3), (5, 4), (10, 1)):
            folder = self.root / str(pid)
            (folder / "fd").mkdir(parents=True)
            (folder / "fd" / "1").touch()
            fields = ["R", str(parent)] + ["0"] * 9 + ["1", "2", "3", "4", "0", "0", "3"]
            (folder / "stat").write_text(f'{pid} (a) name) ' + " ".join(fields))
            (folder / "smaps_rollup").write_text("Pss: 4 kB\nPss_Dirty: 1 kB\nRss: 9 kB\n")
        ancestry = {1: [3, 10], 3: [4], 4: [5]}
        s = process_tree(3, self.root, ancestry)
        self.assertEqual([s[k] for k in ("processes", "threads", "fds", "ticks",
                                        "rss_kib", "pss_kib")], [3, 9, 3, 30, 27, 12])
        (self.root / "5" / "smaps_rollup").write_text("Rss: 9 kB\n")
        with self.assertRaises(KeyError):
            process_tree(3, self.root, ancestry)
        with self.assertRaises(ProcessLookupError):
            process_tree(3, self.root, {3: [10]})

    @unittest.skipUnless(sys.platform == "linux", "Linux procfs only")
    def test_live_tree(self):
        # Hold an idle subprocess and its child until the sampler has finished.
        code = ("import subprocess,sys\n"
                "with subprocess.Popen(['cat'],stdin=subprocess.PIPE) as p:\n"
                " print('ready',flush=True)\n"
                " sys.stdin.read()\n")
        with subprocess.Popen([sys.executable, "-I", "-c", code], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, cwd=self.root) as child:
            self.assertEqual(child.stdout.readline(), b"ready\n")
            data = process_tree(child.pid)
            self.assertEqual(data["processes"], 2)
            self.assertGreater(data["pss_kib"], 0)
            self.assertGreaterEqual(data["rss_kib"], data["pss_kib"])

    @unittest.skipUnless(shutil.which("Xvfb") and shutil.which("xdpyinfo"), "Xvfb unavailable")
    def test_private_display_authentication(self):
        original = os.environ.get("XAUTHORITY")
        with server(self.root) as display:
            env = environment(self.root, self.root / "cache") | display
            for allowed in (True, False):
                if not allowed:
                    env["XAUTHORITY"] = str(self.root / "missing")
                result = subprocess.run(["xdpyinfo"], env=env, timeout=5,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                self.assertEqual(result.returncode == 0, allowed)
        self.assertEqual(os.environ.get("XAUTHORITY"), original)


if __name__ == "__main__":
    unittest.main()
