# SPDX-License-Identifier: GPL-3.0-or-later
"""Only synthetic files, processes and Windows API responses are used here."""
import contextlib
import ctypes as C
from ctypes import wintypes as W
import io
import json
import os
from pathlib import Path, PureWindowsPath
import stat
import struct
import tempfile
import unittest
from unittest.mock import Mock, patch
from zipfile import ZipFile

import launch_windows as launch

BUILD = launch.Build("0.1.0-alpha.1", "windows-x64", "a" * 40, 0)


def pe_fixture(machine=0x8664, flags=2, subsystem=2, cert=0):
    binary = bytearray(512)
    binary[:2] = b"MZ"
    struct.pack_into("<I", binary, 60, 64)
    struct.pack_into("<4sH", binary, 64, b"PE\0\0", machine)
    struct.pack_into("<HHH", binary, 84, 240, flags, 0x20b)
    struct.pack_into("<H", binary, 156, subsystem)
    struct.pack_into("<I", binary, 232, cert)
    return bytes(binary)


def package_fixture(root, binary, embedded_change=None):
    folder = root / "dist" / BUILD.prefix
    folder.mkdir(parents=True, exist_ok=True)
    archive = folder / f"{BUILD.prefix}-portable.zip"
    manifest = folder / f"{BUILD.prefix}-manifest.json"
    lock = root / "Cargo.lock"
    lock.write_bytes(b"synthetic")
    info = dict(source_commit=BUILD.commit, app_id=launch.APP_ID, version=BUILD.version,
                platform=BUILD.platform, architecture="x86_64", target=BUILD.target,
                channel="development", lab=False, updates=False, notarized=False, owner_signed=False,
                source=f"{launch.REPOSITORY}/tree/{BUILD.commit}",
                run=f"{launch.REPOSITORY}/actions/runs/123", cargo_lock_sha256=launch.digest(lock),
                cargo_executable=dict(file="oblique.exe", bytes=len(binary),
                                      sha256=launch.verify.digest(binary)))
    with ZipFile(archive, "w") as bundle:
        for name in (*launch.verify.DOCUMENTS, "SBOM.cdx.json", "DEPENDENCY_NOTICES.txt"):
            bundle.writestr("Oblique/" + Path(name).name, b"fixture")
        bundle.writestr("Oblique/BUILD.json", json.dumps(info | (embedded_change or {})))
        bundle.writestr("Oblique/oblique.exe", binary)
    info["files"] = [dict(file=archive.name, bytes=archive.stat().st_size, sha256=launch.digest(archive))]
    manifest.write_text(json.dumps(info), encoding="utf-8")
    return archive, manifest, info


class WindowsLaunch(unittest.TestCase):
    def setUp(self):
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.enterContext(patch.object(launch, "ROOT", self.root))
        self.enterContext(patch.dict(os.environ, GITHUB_RUN_ID="123", LOCALAPPDATA=str(self.root)))

    def test_rejects_external_workflows_and_self_hosted_runners(self):
        env = dict(launch.EXPECTED, GITHUB_SHA=BUILD.commit, GITHUB_WORKFLOW_SHA=BUILD.commit,
                   GITHUB_RUN_ID="123")
        self.assertTrue(launch.eligible(env))
        for name in env:
            self.assertFalse(launch.eligible({**env, name: "other"}))

    def test_only_current_portable_package(self):
        binary = pe_fixture()
        archive, manifest, info = package_fixture(self.root, binary)
        self.assertEqual(launch.package(BUILD), binary)
        for key in ("source_commit", "source", "app_id", "version", "platform", "architecture",
                    "target", "channel", "run", "cargo_lock_sha256",
                    "lab", "updates", "notarized", "owner_signed"):
            changed = True if info[key] is False else "other"
            manifest.write_text(json.dumps(info | {key: changed}), encoding="utf-8")
            with self.subTest(key=key), self.assertRaisesRegex(RuntimeError, "identity"):
                launch.package(BUILD)
        manifest.write_text(json.dumps(info), encoding="utf-8")
        archive.write_bytes(archive.read_bytes() + b"x")
        with self.assertRaisesRegex(RuntimeError, "portable archive"):
            launch.package(BUILD)
        package_fixture(self.root, binary, {"lab": True})
        with self.assertRaisesRegex(RuntimeError, "Embedded"):
            launch.package(BUILD)

    def test_rejects_invalid_pe_even_when_hashes_match(self):
        for binary in (b"not PE", pe_fixture(machine=0xaa64), pe_fixture(flags=0x2002),
                       pe_fixture(subsystem=3), pe_fixture(cert=1)):
            package_fixture(self.root, binary)
            with self.subTest(header=binary[:8]), self.assertRaises((RuntimeError, ValueError)):
                launch.package(BUILD)

    def test_shell_path_uses_current_token_and_frees_buffer(self):
        shell, ole, kernel = Mock(), Mock(), Mock()
        memory = C.create_unicode_buffer(r"C:\Users\synthetic\AppData\Local")

        def query(guid, flags, token, result):
            self.assertEqual(C.string_at(guid, 16).hex(), "8527b3f1ba6fcf4f9d557b8e7f157091")
            self.assertEqual((flags, token), (0, None))
            C.cast(result, C.POINTER(C.c_wchar_p))[0] = C.cast(memory, C.c_wchar_p)
            return 0

        shell.SHGetKnownFolderPath.side_effect = query
        kernel.GetDriveTypeW.return_value = 3
        libraries = {"shell32": shell, "ole32": ole, "kernel32": kernel}
        with patch.object(C, "WinDLL", create=True, side_effect=libraries.__getitem__), \
                patch.object(launch, "Path", PureWindowsPath):
            self.assertEqual(launch.known_local_app_data(), PureWindowsPath(memory.value))
            ole.CoTaskMemFree.assert_called_once()
            kernel.GetDriveTypeW.return_value = 4
            with self.assertRaisesRegex(RuntimeError, "fixed local"):
                launch.known_local_app_data()
            shell.SHGetKnownFolderPath.side_effect = None
            shell.SHGetKnownFolderPath.return_value = -1
            with self.assertRaisesRegex(RuntimeError, "current Windows profile"):
                launch.known_local_app_data()
            self.assertEqual(ole.CoTaskMemFree.call_count, 3)

    def test_profile_must_be_new_then_empty(self):
        data = self.root / "folzy1092/Oblique/data"
        launch.check_profile(self.root, False)
        with self.assertRaisesRegex(RuntimeError, "Missing"):
            launch.check_profile(self.root, True)
        data.mkdir(parents=True)
        with self.assertRaisesRegex(RuntimeError, "Existing"):
            launch.check_profile(self.root, False)
        initial = launch.check_profile(self.root, True)
        os.utime(data, ns=(initial.st_atime_ns, initial.st_mtime_ns - 5_000_000_000))
        with self.assertRaisesRegex(RuntimeError, "modified"):
            launch.check_profile(self.root, True, previous=initial)
        (data / "fixture").write_bytes(b"x")
        with self.assertRaisesRegex(RuntimeError, "contents"):
            launch.check_profile(self.root, True)
        with self.assertRaisesRegex(RuntimeError, "local app data"):
            launch.check_profile(data, False)

    def test_profile_rejects_reparse_points(self):
        link = Mock(st_mode=stat.S_IFDIR, st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT)
        with patch.object(Path, "lstat", return_value=link), self.assertRaisesRegex(
                RuntimeError, "profile link"):
            launch.check_profile(self.root, False)

    def test_restart_failure_cannot_trigger_driver_substitution(self):
        data = self.root / "folzy1092/Oblique/data"
        exe = self.root / "package/oblique.exe"
        exe.parent.mkdir()
        exe.write_bytes(pe_fixture())
        hashes = {exe.name: launch.digest(exe)}

        def sequence(*args):
            if data.exists():
                return False
            data.mkdir(parents=True)
            return True

        with patch.object(launch, "probe", side_effect=sequence) as start:
            with self.assertRaisesRegex(RuntimeError, "reopen"):
                launch.check_windows(exe, self.root, False, hashes)
            self.assertEqual(start.call_count, 2)
        with patch.object(launch, "probe", return_value=True) as start:
            self.assertTrue(launch.check_windows(exe, self.root, True, hashes))
            self.assertEqual(start.call_count, 2)

    def test_changed_runtime_cannot_be_relaunched(self):
        (self.root / "folzy1092/Oblique/data").mkdir(parents=True)
        for changed in ("oblique.exe", "opengl32.dll", "extra"):
            with self.subTest(file=changed), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp).resolve()
                exe = folder / "oblique.exe"
                exe.write_bytes(pe_fixture())
                (folder / "opengl32.dll").write_bytes(b"fixture")
                hashes = {p.name: launch.digest(p) for p in folder.iterdir()}

                def change(*args):
                    (folder / changed).write_bytes(b"changed")
                    return True

                with patch.object(launch, "probe", side_effect=change) as start, \
                        self.assertRaisesRegex(RuntimeError, "launch files|Launch file changed"):
                    launch.check_windows(exe, self.root, True, hashes)
                self.assertEqual(start.call_count, 1)

    def test_close_rechecks_owner_before_posting_to_window_or_error_dialog(self):
        for caption in ("Oblique", "Не удалось открыть Oblique"):
            for owner, thread in ((123, 42), (321, 42), (123, 99), (0, 0)):
                user = Mock()
                identities = iter([(123, 42), (owner, thread)])

                def identify(hwnd, result):
                    pid, tid = next(identities)
                    C.cast(result, C.POINTER(W.DWORD)).contents.value = pid
                    return tid

                def bounds(hwnd, result):
                    box = C.cast(result, C.POINTER(W.RECT)).contents
                    box.right, box.bottom = 640, 480
                    return True

                user.EnumWindows.side_effect = lambda visit, _: visit(7, 0)
                user.GetWindowThreadProcessId.side_effect = identify
                user.GetWindowTextW.side_effect = lambda _, buf, size: setattr(buf, "value", caption)
                user.GetClientRect.side_effect = bounds
                user.IsHungAppWindow.return_value = False
                with self.subTest(caption=caption, owner=owner, thread=thread), \
                        patch.object(C, "WinDLL", create=True, return_value=user), \
                        patch.object(C, "WINFUNCTYPE", create=True, return_value=lambda fn: fn):
                    allowed = (owner, thread) == (123, 42)
                    self.assertEqual(launch.own_window(123, close=True), allowed and caption == "Oblique")
                    if allowed:
                        user.PostMessageW.assert_called_once_with(7, 0x0010, 0, 0)
                    else:
                        user.PostMessageW.assert_not_called()

    @patch("launch_windows.own_window", return_value=True)
    @patch("launch_windows.subprocess.Popen")
    def test_profile_must_stay_empty_while_window_is_open(self, spawn, window):
        data = self.root / "folzy1092/Oblique/data"
        data.mkdir(parents=True)
        proc = spawn.return_value
        proc.poll.return_value = None
        with patch("time.sleep", side_effect=lambda _: (data / "fixture").touch()), \
                self.assertRaisesRegex(RuntimeError, "contents"):
            launch.probe(Path("oblique.exe"), False, self.root)
        window.assert_called_once_with(proc.pid)
        proc.terminate.assert_called_once_with()

    @patch("launch_windows.time.sleep")
    @patch("launch_windows.own_window", return_value=True)
    @patch("launch_windows.subprocess.Popen")
    def test_close_may_not_replace_empty_profile(self, spawn, window, _):
        data = self.root / "folzy1092/Oblique/data"
        data.mkdir(parents=True)
        proc = spawn.return_value
        proc.poll.side_effect = [None, None, 0]

        def close(timeout):
            data.rename(self.root / "previous")
            data.mkdir()
            return 0

        proc.wait.side_effect = close
        with self.assertRaisesRegex(RuntimeError, "replaced"):
            launch.probe(Path("oblique.exe"), False, self.root)
        window.assert_called_with(proc.pid, close=True)
        proc.terminate.assert_not_called()

    @patch("launch_windows.time.sleep")
    @patch("launch_windows.own_window", return_value=True)
    @patch("launch_windows.subprocess.Popen")
    def test_exit_after_close_must_be_clean_even_on_host_graphics(self, spawn, window, _):
        (self.root / "folzy1092/Oblique/data").mkdir(parents=True)
        proc = spawn.return_value
        proc.poll.side_effect = [None, None, 1]
        proc.wait.return_value = 1
        with self.assertRaisesRegex(RuntimeError, "Nonzero exit"):
            launch.probe(Path("oblique.exe"), False, self.root)
        window.assert_called_with(proc.pid, close=True)
        proc.wait.assert_called_once_with(timeout=20)
        proc.terminate.assert_not_called()

    @patch("launch_windows.time.sleep")
    @patch("launch_windows.own_window", return_value=True)
    @patch("launch_windows.subprocess.Popen")
    def test_no_arguments_or_inherited_secrets(self, spawn, window, _):
        proc = Mock(pid=123)
        proc.poll.side_effect = [None, None, 0]
        proc.wait.return_value = 0
        spawn.return_value = proc
        exe = Path("test") / "oblique.exe"
        (self.root / "folzy1092/Oblique/data").mkdir(parents=True)
        with patch.dict(launch.os.environ, {"TOKEN": "synthetic", "GALLIUM_DRIVER": "other"}):
            self.assertTrue(launch.probe(exe, False, self.root))
        self.assertEqual(spawn.call_args.args, ([exe],))
        self.assertNotIn("TOKEN", spawn.call_args.kwargs["env"])
        self.assertNotIn("GALLIUM_DRIVER", spawn.call_args.kwargs["env"])
        window.assert_called_with(123, close=True)
        proc.terminate.assert_not_called()

    @patch("launch_windows.own_window")
    @patch("launch_windows.subprocess.Popen")
    def test_only_native_window_failure_allows_mesa_retry(self, spawn, window):
        spawn.return_value.poll.return_value = 1
        self.assertFalse(launch.probe(Path("oblique.exe"), False, self.root))
        for code, mesa in [(0, False), (2, False), (101, False), (0xc0000005, False), (1, True)]:
            spawn.return_value.poll.return_value = code
            with self.subTest(code=code), self.assertRaisesRegex(RuntimeError, "early exit"):
                launch.probe(Path("oblique.exe"), mesa, self.root)
        window.assert_not_called()


if __name__ == "__main__":
    unittest.main()
