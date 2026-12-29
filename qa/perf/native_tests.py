# SPDX-License-Identifier: GPL-3.0-or-later
"""Synthetic unit and CLI-flow tests. No subprocess, native OS or GUI required."""
import contextlib
import ctypes as C
from io import StringIO
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock, patch

import native
from native import temp_parent
from native_counters import (Entry, MAC, Mac, Memory, Reading, Rusage, WINDOWS, Windows,
                             counters, cpu_units, m5_family, tree)


class Counters(unittest.TestCase):
    def test_native_layouts(self):
        self.assertEqual((C.sizeof(Entry), Entry.pid.offset, Entry.parent.offset), (568, 8, 32))
        self.assertEqual((C.sizeof(Memory), Memory.ws.offset, Memory.private.offset), (80, 16, 72))
        self.assertEqual((C.sizeof(Rusage), Rusage.footprint.offset, Rusage.born.offset), (96, 72, 80))

    def test_tree_and_helper_totals(self):
        family = {1: [2, 3], 3: [4], 5: [6]}
        read = lambda pid: Reading(pid, pid * 1000, {"rss_bytes": pid * 10})
        times, totals = tree(1, read, lambda pid: family.get(pid, []))
        self.assertEqual(set(times), {(i, i) for i in range(1, 5)})
        self.assertEqual(totals, dict(tree_rss_bytes=100, helpers_rss_bytes=90, processes=4))
        for bad in ([1], [2, 2], [0]):
            with self.assertRaises(ValueError):
                tree(1, read, lambda pid: bad if pid == 1 else [])
        with self.assertRaises(ValueError):  # older than its alleged parent
            tree(4, read, lambda pid: [2])

    def test_mach_units_and_coarse_m5_check(self):
        self.assertEqual(cpu_units(24, 1000, 125, 3), (125, 3))
        self.assertEqual(cpu_units(1000, 1000, 125, 3), (1, 1))
        with self.assertRaises(ValueError):
            cpu_units(3, 3000, 125, 3)
        for brand, match in ((b"Apple M5 Pro", True), (b"private", False)):
            def sysctl(key, buf, *_):
                buf.value = brand
                return 0
            self.assertIs(m5_family(sysctl), match)
        self.assertIsNone(m5_family(Mock(return_value=-1)))

    def test_mac_libproc_and_incomplete_enumeration(self):
        def usage(pid, flavor, dest):
            self.assertEqual(flavor, 0)
            item = C.cast(dest, C.POINTER(Rusage)).contents
            item.born, item.user, item.system = pid, 24, 48
            item.resident, item.footprint = 19, 12
            return 0

        def children(pid, buf, size):
            if pid == 7:
                buf[0] = 8
                return 1
            return 0

        mac = Mac.__new__(Mac)
        mac.numer, mac.denom, mac.usage, mac.list_children = 125, 3, usage, children
        times, totals = mac.snapshot(7)
        self.assertEqual(times, {(7, 7): 3000, (8, 8): 3000})
        self.assertEqual(totals["tree_footprint_bytes"], 24)
        self.assertEqual(totals["tree_rss_bytes"], 38)
        self.assertEqual(totals["helpers_footprint_bytes"], 12)
        for bad in (-1, 4096):
            mac.list_children = Mock(return_value=bad)
            with self.assertRaises(OSError):
                mac.snapshot(7)

    def test_windows_api_units_and_close_on_failed_read(self):
        entries = iter([(5, 2), (6, 5), (10, 2)])

        def next_entry(_, dest):
            item = C.cast(dest, C.POINTER(Entry)).contents
            try:
                item.pid, item.parent = next(entries)
            except StopIteration:
                return False
            return True

        def memory(_, dest, size):
            self.assertEqual(size, 80)
            item = C.cast(dest, C.POINTER(Memory)).contents
            item.ws, item.private = 100, 150
            return True

        def cpu(handle, born, exited, system, user):
            for ptr, value in ((born, handle), (system, 10), (user, 20)):
                C.cast(ptr, C.POINTER(C.c_uint64))[0] = value
            return True

        def alive(_, dest):
            C.cast(dest, C.POINTER(C.c_uint32))[0] = 259
            return True

        win = Windows.__new__(Windows)
        win.open = lambda rights, inherit, pid: pid
        win.capture, win.close = Mock(return_value=88), Mock()
        win.first = win.next = next_entry
        win.times, win.memory, win.exit_code = cpu, memory, alive
        with patch.object(C, "get_last_error", create=True, return_value=18):
            times, totals = win.snapshot(5)
        self.assertEqual(times, {(5, 5): 3000, (6, 6): 3000})
        self.assertEqual(totals["tree_private_bytes"], 300)
        self.assertEqual(totals["tree_working_set_bytes"], 200)
        self.assertEqual(totals["helpers_private_bytes"], 150)
        self.assertEqual([c.args[0] for c in win.close.call_args_list], [88, 5, 6])
        win.memory = Mock(return_value=False)
        with self.assertRaises(OSError):
            win.read(9)
        win.close.assert_called_with(9)

    def test_interval_churn_resets_and_one_core_units(self):
        start = {(1, 1): 200, (2, 2): 300}
        self.assertEqual(native.interval(start, {(1, 1): 300, (2, 2): 400}, 100)
                         ["cpu_one_core_pct"], 200)
        for current, expected in (({(1, 1): 201}, "tree_changed"),
                                  ({(1, 1): 201, (2, 3): 400}, "tree_changed"),
                                  ({(1, 1): 100, (2, 2): 1000}, "counter_reset")):
            self.assertEqual(native.interval(start, current, 100), {"error": expected})
        stats = native.distribution(list(range(1, 20)) + [1234])
        self.assertEqual([stats[k] for k in ("p50", "p95", "p99", "peak")], [10, 19, 1234, 1234])
        self.assertGreater(stats["sample_variance"], 0)


class Runner(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        (self.root / "Cargo.lock").write_bytes(b"fixture")
        self.proc = Mock(pid=12345678)
        self.proc.poll.return_value = None
        self.clock = 0
        self.calls = 0
        self.output = StringIO()
        self.backend = Mock(target=MAC, numer=125, denom=3, m5_family=True, os_build=[1, 2, 3])
        self.backend.snapshot.side_effect = self.sample
        self.folder = self.root / "private/native-smoke-001"
        self.enterContext(patch.object(native, "ROOT", self.root))
        self.enterContext(patch.object(native, "temp_parent", return_value=self.root))
        self.enterContext(patch.object(native, "monotonic_ns", side_effect=lambda: self.clock))
        self.enterContext(patch.object(native, "sleep", side_effect=self.advance))
        self.spawn = self.enterContext(patch.object(subprocess, "Popen", return_value=self.proc))
        self.enterContext(contextlib.redirect_stdout(self.output))

    def advance(self, seconds):
        self.clock += round(seconds * native.SECOND)

    def sample(self, pid):
        self.calls += 1
        return {(pid, 55): self.calls * native.SECOND}, dict(
            processes=1, tree_footprint_bytes=2**20, helpers_footprint_bytes=0)

    def image(self, target=MAC, lab=True):
        binary = self.root / "target" / target / "release" / ("oblique" if target == MAC else "oblique.exe")
        binary.parent.mkdir(parents=True, exist_ok=True)
        data = bytearray(256)
        if target == MAC:
            # Thin arm64 Mach-O, CPU_SUBTYPE_ARM64_ALL, MH_EXECUTE.
            data[:16] = bytes.fromhex("cffaedfe 0c000001 00000000 02000000")
        else:
            data[:2] = b"MZ"
            struct.pack_into("<I", data, 60, 80)
            data[80:86] = b"PE\0\0\x64\x86"
            data[102] = 2
            data[104:106] = b"\x0b\x02"
        if lab:
            data += b"oblique-qa-v1 --lab"
        else:
            # Incidental CLI strings or a translated title cannot identify the lab.
            data += "--lab-capture Oblique · Синтетический стенд".encode()
        binary.write_bytes(data)
        binary.chmod(0o700)
        return binary

    def run_trial(self):
        return native.run(self.backend, "1" * 40, "smoke", 1)

    def report(self):
        return json.loads((self.folder / "summary.json").read_text())

    def test_unsupported_host_and_unmarked_or_wrong_arch(self):
        with patch.object(sys, "platform", "linux"), self.assertRaises(OSError):
            counters()
        for target in (MAC, WINDOWS):
            with self.assertRaises(ValueError):
                native.identify(self.image(target, False), target)
            binary = self.image(target)
            self.assertGreater(native.identify(binary, target)["artifact_bytes"], 256)
            with self.assertRaises(ValueError):
                native.identify(binary, MAC if target == WINDOWS else WINDOWS)
        self.image(MAC, False)
        with self.assertRaises(ValueError):
            self.run_trial()
        self.spawn.assert_not_called()

    def test_rejects_non_arm64_or_non_executable_macho_with_marker(self):
        for offset, value in ((4, 0x01000007), (12, 6)):  # CPU_TYPE_X86_64, MH_DYLIB
            binary = self.image()
            with binary.open("r+b") as stream:
                stream.seek(offset)
                stream.write(struct.pack("<I", value))
            with self.assertRaisesRegex(native.PreflightError, "format or architecture"):
                self.run_trial()
        self.spawn.assert_not_called()

    def test_cli_identifies_preflight_failures_without_disclosing_paths_or_errors(self):
        args = ["native.py", "--suite", "smoke", "--sha", "a" * 40, "--trial", "1"]

        def check(message):
            err = StringIO()
            with patch.object(sys, "argv", args), patch.object(native, "counters", return_value=self.backend), \
                    contextlib.redirect_stderr(err), self.assertRaises(SystemExit) as caught:
                native.main()
            self.assertEqual(caught.exception.code, 2)
            self.assertIn(message, err.getvalue())
            self.assertNotIn(str(self.root), err.getvalue())
            self.assertNotIn("private-test", err.getvalue())
            self.spawn.assert_not_called()

        check("Missing or unsafe native release executable")
        self.image().write_bytes(b"bad")
        check("executable or its header")
        self.image(lab=False)
        check("Missing lab marker")
        self.image()
        with patch.object(native.hashlib, "file_digest", side_effect=OSError("private-test")):
            check("Cannot read Cargo.lock")
        with patch.object(native, "save", side_effect=OSError("private-test")):
            check("private output directory")

    def test_cli_forbids_other_commands_and_redacts_bad_arguments(self):
        args = ["native.py", "--suite", "smoke", "--sha", "a" * 40, "--trial", "1"]
        for extra in (["--pid", "private-test"], ["--suite", "private-test"],
                      ["--trial", "private-test"], ["--sha", "private-test"]):
            err = StringIO()
            with patch.object(sys, "argv", args + extra), contextlib.redirect_stderr(err), \
                    self.assertRaises(SystemExit) as caught:
                native.main()
            self.assertEqual(caught.exception.code, 2)
            self.assertNotIn("private-test", err.getvalue())
        self.spawn.assert_not_called()

    def test_windows_rejects_nonlocal_temp_names(self):
        with patch.object(os, "name", "nt"):
            for bad in ("", ".", r"C:shared", r"C:\..\shared", r"\\host\share", r"\\?\C:\tmp"):
                with patch.dict(os.environ, {"TMP": bad}, clear=True), self.assertRaises(ValueError):
                    temp_parent()

    def test_only_windows_can_request_the_fixed_ci_software_renderer(self):
        for system, driver, expected in (("nt", "llvmpipe", "llvmpipe"),
                                         ("nt", "other", None), ("posix", "llvmpipe", None)):
            ambient = {"SYSTEMROOT": r"C:\Windows", "GALLIUM_DRIVER": driver,
                       "GITHUB_TOKEN": "private-test", "MESA_LOADER_DRIVER_OVERRIDE": "other"}
            with self.subTest(system=system, driver=driver), patch.object(os, "name", system), \
                    patch.dict(os.environ, ambient, clear=True):
                child = native.environment("isolated")
                self.assertEqual(child.get("GALLIUM_DRIVER"), expected)
                self.assertNotIn("GITHUB_TOKEN", child)
                self.assertNotIn("MESA_LOADER_DRIVER_OVERRIDE", child)

    def test_mac_child_receives_only_isolated_paths(self):
        ambient = {"GITHUB_ACTIONS": "true", "GALLIUM_DRIVER": "llvmpipe",
                   "DYLD_INSERT_LIBRARIES": "private-test", "HOME": "private-test"}
        with patch.object(os, "name", "posix"), patch.dict(os.environ, ambient, clear=True):
            self.assertEqual(native.environment("sandbox"), {key: "sandbox" for key in (
                "HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TMP", "TEMP", "TMPDIR",
                "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME")})

    def test_windows_hosted_mesa_keeps_native_temp_separate_from_the_sandbox(self):
        ambient = {"SYSTEMROOT": r"C:\Windows", "GALLIUM_DRIVER": "llvmpipe",
                   "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
                   "GITHUB_TOKEN": "private-test"}
        with patch.object(os, "name", "nt"), patch.dict(os.environ, ambient, clear=True):
            child = native.environment("sandbox")
            for key in ("TMP", "TEMP", "TMPDIR"):
                self.assertEqual(child[key], str(self.root))
            for key in ("HOME", "APPDATA", "USERPROFILE", "LOCALAPPDATA"):
                self.assertEqual(child[key], "sandbox")
            self.assertNotIn("GITHUB_TOKEN", child)

    def test_windows_mesa_keeps_temp_isolated_without_a_hosted_runner(self):
        base = {"SYSTEMROOT": r"C:\Windows", "GALLIUM_DRIVER": "llvmpipe"}
        for metadata in ({"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"},
                         {"GITHUB_ACTIONS": "true"}, {"RUNNER_ENVIRONMENT": "github-hosted"}):
            with self.subTest(metadata=metadata), patch.object(os, "name", "nt"), \
                    patch.dict(os.environ, base | metadata, clear=True):
                child = native.environment("sandbox")
                self.assertEqual(child["GALLIUM_DRIVER"], "llvmpipe")
                for key in ("TMP", "TEMP", "TMPDIR"):
                    self.assertEqual(child[key], "sandbox")

    def test_software_renderer_request_is_visible_in_the_run_and_ci_log(self):
        self.backend.target = WINDOWS
        self.image(WINDOWS)
        with patch.object(native, "requested_driver", return_value="llvmpipe"):
            self.assertEqual(self.run_trial(), 0)
        run = json.loads((self.folder / "run.json").read_bytes())
        preview = json.loads(self.output.getvalue().splitlines()[-1])
        self.assertEqual(run["requested_driver"], "llvmpipe")
        self.assertEqual(preview["requested_driver"], "llvmpipe")
        self.assertFalse(run["physical_device_verified"])
        self.assertFalse(run["workload_verified"])
        self.assertEqual(preview["verdict"], "inconclusive")

    def test_isolated_lab_launch_and_redacted_report(self):
        binary = self.image()
        with patch.dict(os.environ, {"TOKEN": "private-test", "HOME": "original",
                                     "GITHUB_ACTIONS": "false"}):
            self.assertEqual(self.run_trial(), 0)
        self.spawn.assert_called_once()
        args, kwargs = self.spawn.call_args
        self.assertEqual(args[0], [binary, "--lab"])
        self.assertEqual(kwargs["cwd"].parent, self.root)
        self.assertFalse(kwargs["cwd"].exists())
        for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TMPDIR", "TMP", "TEMP"):
            self.assertEqual(kwargs["env"][key], str(kwargs["cwd"]))
        self.assertNotIn("TOKEN", kwargs["env"])
        for key in ("stdin", "stdout", "stderr"):
            self.assertEqual(kwargs[key], subprocess.DEVNULL)
        self.proc.terminate.assert_called_once()
        report = self.report()
        self.assertEqual(report["verdict"], "inconclusive")
        self.assertEqual(report["cpu_one_core_pct"], 100)
        self.assertEqual(report["metrics"]["cpu_one_core_pct"]["n"], 5)
        self.assertEqual(report["metrics"]["tree_footprint_bytes"]["n"], 6)
        self.assertIn('"mean_tree_footprint_mib": 1.0', self.output.getvalue())
        raw = self.output.getvalue() + "".join(f.read_text() for f in self.folder.iterdir())
        for token in (str(self.root), "private-test", "original", str(self.proc.pid), "oblique"):
            self.assertNotIn(token, raw)
        with self.assertRaises(FileExistsError):
            self.run_trial()
        self.spawn.assert_called_once()

    def test_steady_ten_minute_coverage_and_phase_boundary(self):
        self.image()
        self.folder = self.root / "private/native-steady-001"
        self.assertEqual(native.run(self.backend, "a" * 40, "steady", 1), 0)
        rows = [json.loads(s) for s in (self.folder / "samples.jsonl").read_text().splitlines()]
        self.assertEqual(len(rows), 630)
        self.assertEqual(rows[28]["phase"], "warmup")
        self.assertEqual(rows[29]["phase"], "measure")
        self.assertNotIn("cpu_ns", rows[29])
        self.assertEqual(rows[30]["interval_ns"], native.SECOND)
        report = self.report()
        self.assertEqual(report["covered_ns"], 600 * native.SECOND)
        self.assertEqual(report["metrics"]["tree_footprint_bytes"]["n"], 601)
        self.assertEqual(report["metrics"]["cpu_one_core_pct"]["n"], 600)

    def test_missed_and_failed_samples_retained(self):
        def delayed(pid):
            result = self.sample(pid)
            if self.calls == 5:
                self.advance(2.1)
            if self.calls == 7:
                raise OSError("private-test")
            return result
        self.image()
        self.backend.snapshot.side_effect = delayed
        self.assertEqual(self.run_trial(), 1)
        report = self.report()
        self.assertEqual(report["outcome"], "incomplete")
        self.assertEqual(report["issues"], {"sample_overrun": 1, "missed_tick": 1, "unavailable": 1})
        self.assertIsNone(report["cpu_one_core_pct"])
        raw = (self.folder / "samples.jsonl").read_text()
        self.assertEqual(len(raw.splitlines()), 10)
        self.assertNotIn("private-test", raw + self.output.getvalue())

    def test_early_exit_and_interrupt_are_not_success(self):
        self.image()
        self.proc.poll.return_value = 2
        self.assertEqual(self.run_trial(), 1)
        self.assertEqual(self.report()["outcome"], "early_exit")
        self.proc.terminate.assert_not_called()
        self.proc.poll.return_value = None
        self.backend.snapshot.side_effect = KeyboardInterrupt()
        self.folder = self.root / "private/native-smoke-002"
        self.assertEqual(native.run(self.backend, "1" * 40, "smoke", 2), 1)
        self.assertEqual(self.report()["outcome"], "interrupted")
        self.proc.terminate.assert_called_once()


if __name__ == "__main__":
    unittest.main()
