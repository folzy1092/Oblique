# SPDX-License-Identifier: GPL-3.0-or-later
"""Synthetic packaging and process fixtures only. Never launch an application."""

import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch
from zipfile import ZipFile, ZipInfo

import launch_apple as smoke
from packaging_tests import COMMIT, SYSTEM_LIB, mac_fixture

BUILD = smoke.Build("0.1.0-alpha.1", "macos-arm64", COMMIT, 1790000000)


def fixture(root):
    folder = root / "dist" / BUILD.prefix
    folder.mkdir(parents=True)
    archive = folder / f"{BUILD.prefix}.app.zip"
    manifest = folder / f"{BUILD.prefix}-manifest.json"
    lock = root / "Cargo.lock"
    lock.write_bytes(b"synthetic")
    info = dict(source_commit=COMMIT, version=BUILD.version, platform=BUILD.platform,
                app_id=smoke.APP_ID, architecture="aarch64", target=BUILD.target,
                source=f"{smoke.REPOSITORY}/tree/{COMMIT}", cargo_lock_sha256=smoke.digest(lock),
                channel="development", lab=False, updates=False, notarized=False,
                owner_signed=False, run=f"{smoke.REPOSITORY}/actions/runs/123")
    plist = smoke.macos.info(BUILD) | {"LSMinimumSystemVersion": "11.0"}
    binary = mac_fixture()
    docs = {Path(n).name: b"fixture" for n in smoke.verify.DOCUMENTS}
    docs.update({"BUILD.json": json.dumps(info).encode(), "SBOM.cdx.json": b"{}",
                 "DEPENDENCY_NOTICES.txt": b"notice"})
    files = {"Resources/Notices/" + k: v for k, v in docs.items()}
    files["Resources/Oblique.icns"] = b"icon"
    hashes = {k: {"hash2": smoke.verify.sha256(v).digest()} for k, v in files.items()}
    files["_CodeSignature/CodeResources"] = plistlib.dumps({"files2": hashes})
    files["Info.plist"] = plistlib.dumps(plist)
    files["MacOS/oblique"] = binary
    with ZipFile(archive, "w") as app:
        app.writestr("Oblique.app/", b"")
        for name in ("", "_CodeSignature/", "MacOS/", "Resources/", "Resources/Notices/"):
            app.writestr(smoke.verify.MAC + name, b"")
        for name, data in files.items():
            entry = ZipInfo(smoke.verify.MAC + name)
            entry.external_attr = (0o100755 if name == "MacOS/oblique" else 0o100644) << 16
            app.writestr(entry, data)
    info["files"] = [dict(file=archive.name, bytes=archive.stat().st_size, sha256=smoke.digest(archive))]
    info["native"] = dict(bundle_version=plist["CFBundleVersion"], libraries=[SYSTEM_LIB],
                          adhoc_executable_sha256=smoke.verify.digest(binary))
    manifest.write_text(json.dumps(info), encoding="utf-8")
    return archive, manifest, info


class LaunchTests(unittest.TestCase):
    def test_only_dedicated_hosted_job(self):
        env = dict(GITHUB_ACTIONS="true", RUNNER_ENVIRONMENT="github-hosted", RUNNER_OS="macOS",
                   RUNNER_ARCH="ARM64", GITHUB_REPOSITORY=smoke.REPO, GITHUB_REF="refs/heads/main",
                   GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_SHA=COMMIT, GITHUB_WORKFLOW_SHA=COMMIT,
                   GITHUB_WORKFLOW_REF=f"{smoke.REPO}/.github/workflows/native.yml@refs/heads/main")
        with patch.dict(os.environ, env, clear=True), patch("platform.system", return_value="Darwin"), \
                patch("platform.machine", return_value="arm64"), patch("subprocess.check_output") as git:
            for key in env.keys() - {"GITHUB_SHA", "GITHUB_WORKFLOW_SHA"}:
                with self.subTest(key=key), patch.dict(os.environ, {key: "other"}), self.assertRaises(RuntimeError):
                    smoke.runner()
            git.assert_not_called()
            git.side_effect = [COMMIT.encode(), b"modified", COMMIT.encode(), b""]
            with self.assertRaisesRegex(RuntimeError, "clean"):
                smoke.runner()
            self.assertEqual(smoke.runner().commit, COMMIT)

    @patch.dict(os.environ, {"GITHUB_RUN_ID": "123"})
    def test_exact_current_zip_and_manifest(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(smoke, "ROOT", Path(tmp).resolve()):
            archive, manifest, info = fixture(smoke.ROOT)
            self.assertEqual(smoke.package(BUILD), (archive, "MacOS/oblique", smoke.digest(archive)))
            for changed in ({"lab": True}, {"source_commit": "0" * 40}, {"run": "other"},
                            {"source": "other"}, {"cargo_lock_sha256": "0" * 64},
                            {"native": info["native"] | {"adhoc_executable_sha256": "0" * 64}}):
                manifest.write_text(json.dumps(info | changed), encoding="utf-8")
                with self.assertRaisesRegex(RuntimeError, "Wrong build|Executable mismatch"):
                    smoke.package(BUILD)
            manifest.write_text(json.dumps(info), encoding="utf-8")
            archive.write_bytes(archive.read_bytes() + b"x")
            with self.assertRaisesRegex(RuntimeError, "ZIP mismatch"):
                smoke.package(BUILD)

    def test_stable_window_scoped_to_live_child(self):
        child = Mock(pid=123)
        child.poll.return_value = None
        with patch("subprocess.run") as run, patch("time.sleep"), patch("time.monotonic") as clock:
            clock.side_effect = range(20)
            run.side_effect = [Mock(returncode=n) for n in (0, 1, 0, 0)]
            smoke.observe(child, "probe", Path("work"))
            self.assertEqual([c.args[0] for c in run.call_args_list], [["probe", "123"]] * 4)
            child.poll.return_value = 1
            with self.assertRaisesRegex(smoke.StartupError, "exited"):
                smoke.observe(child, "probe", Path("work"))

    def test_probe_failure_and_stuck_app_are_not_success(self):
        child = Mock(pid=123)
        child.poll.return_value = None
        with patch("subprocess.run", return_value=Mock(returncode=2)), self.assertRaisesRegex(
                smoke.StartupError, "probe unavailable"):
            smoke.observe(child, "probe", Path("work"))
        with tempfile.TemporaryDirectory() as tmp, patch("subprocess.Popen", return_value=child), \
                patch.object(smoke, "observe", side_effect=smoke.StartupError("probe failed")):
            child.wait.side_effect = [subprocess.TimeoutExpired("binary", 5), 0]
            with self.assertRaisesRegex(smoke.StartupError, "SIGTERM"):
                smoke.launch("binary", "probe", Path(tmp), Mock())
            child.terminate.assert_called_once_with()
            child.kill.assert_called_once_with()
            self.assertEqual(child.wait.call_count, 2)

    def test_normal_quit_and_restart_require_the_same_empty_directory(self):
        for replaced in (None, 1, 2, 3, 4):
            children = [Mock(pid=123), Mock(pid=456)]
            for child in children:
                child.poll.side_effect = [None, 0]
                child.wait.return_value = 0
            with self.subTest(replaced=replaced), tempfile.TemporaryDirectory() as tmp, \
                    patch("subprocess.Popen", side_effect=children) as start, \
                    patch("subprocess.run", return_value=Mock(returncode=0)) as request, \
                    patch.object(smoke, "observe") as observe, patch.object(smoke, "verify_profile") as check:
                work = Path(tmp)
                home = work / "home"
                bundle = Mock()
                old, new = work.stat(), work.parent.stat()
                check.side_effect = [new if replaced and i >= replaced else old for i in range(5)]
                if replaced:
                    with self.assertRaisesRegex(smoke.StartupError, "replaced"):
                        smoke.launch("binary", "probe", work, bundle)
                else:
                    smoke.launch("binary", "probe", work, bundle)
                launched = children[:1] if replaced in (1, 2) else children
                self.assertEqual([c.kwargs["cwd"] for c in start.call_args_list], [home] * len(launched))
                self.assertEqual([c.args[0] for c in observe.call_args_list], launched)
                self.assertEqual([c.args[0] for c in request.call_args_list],
                                 [["probe", str(c.pid), "--quit", smoke.APP_ID, "binary"] for c in launched])
                self.assertEqual(bundle.call_count, 2 if replaced is None else int(replaced > 1))
                for child in launched:
                    child.wait.assert_called_once_with(timeout=20)
                    child.terminate.assert_not_called()
                    child.kill.assert_not_called()

    def test_refused_timed_out_or_abnormal_quit_never_restarts(self):
        for request, code in ((1, None), (3, None), (0, None), (0, -15), (0, 1)):
            child = Mock(pid=123)
            child.poll.side_effect = [None, code]
            if not request and code is None:
                child.wait.side_effect = [subprocess.TimeoutExpired("binary", 20), 0]
            else:
                child.wait.return_value = code or 0
            with self.subTest(request=request, code=code), tempfile.TemporaryDirectory() as tmp, \
                    patch("subprocess.Popen", return_value=child) as start, \
                    patch("subprocess.run", return_value=Mock(returncode=request)), \
                    patch.object(smoke, "observe"), patch.object(smoke, "verify_profile"):
                with self.assertRaisesRegex(smoke.StartupError, "quit"):
                    smoke.launch("binary", "probe", Path(tmp), Mock())
                self.assertEqual(start.call_count, 1)
                self.assertEqual(child.terminate.call_count, int(code is None))

    @unittest.skipUnless(os.name == "posix", "Unix profile permissions")
    def test_private_directory_rejects_even_one_unattended_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp).resolve()
            profile = home / "Library/Application Support" / smoke.APP_ID
            profile.mkdir(mode=0o700, parents=True)
            initial = smoke.verify_profile(home)
            self.assertTrue(os.path.samestat(profile.stat(), initial))
            os.utime(profile, ns=(initial.st_atime_ns, initial.st_mtime_ns - 5_000_000_000))
            with self.assertRaisesRegex(smoke.StartupError, "modified"):
                smoke.require_same_profile(initial, smoke.verify_profile(home))
            (profile / "fixture").touch()
            with self.assertRaisesRegex(smoke.StartupError, "contents"):
                smoke.verify_profile(home)

    def test_timeout_does_not_leak_secrets_or_leave_a_child(self):
        with tempfile.TemporaryDirectory() as tmp, patch("subprocess.Popen") as popen, \
                patch.dict(os.environ, {"GITHUB_TOKEN": "secret", "DYLD_INSERT_LIBRARIES": "unsafe"}), \
                patch("time.monotonic", side_effect=[0, 31]):
            child = popen.return_value
            child.poll.return_value = None
            with self.assertRaisesRegex(smoke.StartupError, "stable window"):
                smoke.launch("binary", "probe", Path(tmp), Mock())
            home = Path(tmp) / "home"
            popen.assert_called_once_with(["binary"], cwd=home, env=smoke.environment(home), **smoke.QUIET)
            env = popen.call_args.kwargs["env"]
            self.assertNotIn("GITHUB_TOKEN", env)
            self.assertNotIn("DYLD_INSERT_LIBRARIES", env)
            self.assertEqual(env["HOME"], str(home))
            self.assertEqual(popen.call_args.kwargs["stderr"], subprocess.DEVNULL)
            child.terminate.assert_called_once_with()
            child.wait.assert_called_once_with(timeout=5)
            child.kill.assert_not_called()


if __name__ == "__main__":
    unittest.main()
