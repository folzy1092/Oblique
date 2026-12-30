# SPDX-License-Identifier: GPL-3.0-or-later
"""Start only this job's Apple Silicon development ZIP on a disposable Actions Mac.

This checks launch, normal quit, restart and a private directory. It cannot certify Finder
or Gatekeeper behavior, contents of the window, or physical M5 compatibility.
"""

import json
import os
from pathlib import Path
import platform
import stat
import subprocess
import sys
import tempfile
import time
import tomllib
from zipfile import ZipFile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from common import ROOT, digest, require
from identity import APP_ID, Build, REPOSITORY
import macos
import verify_artifact as verify

REPO = REPOSITORY.removeprefix("https://github.com/")
QUIET = dict(stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class StartupError(Exception):
    """Only fixed, safe-to-log startup failures."""


def runner():
    expected = {
        "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
        "RUNNER_OS": "macOS", "RUNNER_ARCH": "ARM64",
        "GITHUB_REPOSITORY": REPO, "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_REF": "refs/heads/main",
        "GITHUB_WORKFLOW_REF": f"{REPO}/.github/workflows/native.yml@refs/heads/main",
    }
    require(all(os.getenv(k) == v for k, v in expected.items()) and
            (platform.system(), platform.machine()) == ("Darwin", "arm64"),
            "Requires the hosted Apple Silicon packaging job")

    def git(*args):
        return subprocess.check_output(["/usr/bin/git", *args], cwd=ROOT, timeout=15,
                                       stderr=subprocess.DEVNULL).decode().strip()

    commit = os.environ["GITHUB_SHA"]
    require(commit == os.environ["GITHUB_WORKFLOW_SHA"] == git("rev-parse", "HEAD") and
            not git("status", "--porcelain=v1", "--untracked-files=normal"),
            "Requires a clean workflow checkout")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    return Build(version, "macos-arm64", commit, 0)


def package(build):
    folder = ROOT / "dist" / build.prefix
    archive = folder / f"{build.prefix}.app.zip"
    manifest = folder / f"{build.prefix}-manifest.json"
    require(all(p.is_file() and p.resolve() == p for p in (archive, manifest)),
            "Expected local build files")
    info = json.loads(manifest.read_bytes())
    require(info["source_commit"] == build.commit and info["app_id"] == APP_ID and
            info["source"] == f"{REPOSITORY}/tree/{build.commit}" and
            info["cargo_lock_sha256"] == digest(ROOT / "Cargo.lock") and
            info["version"] == build.version and info["platform"] == build.platform and
            info["architecture"] == "aarch64" and info["target"] == build.target and
            info["run"] == f"{REPOSITORY}/actions/runs/{os.environ['GITHUB_RUN_ID']}" and
            info["channel"] == "development" and all(info[k] is False for k in
                ("lab", "updates", "notarized", "owner_signed")), "Wrong build")
    entry, = [p for p in info["files"] if p["file"] == archive.name]
    require(entry["bytes"] == archive.stat().st_size and entry["sha256"] == digest(archive),
            "ZIP mismatch")
    with ZipFile(archive) as app:
        verify.structure(app)
        notices = verify.package_layout(app, True)
        require(json.loads(app.read(notices + "BUILD.json")) ==
                {k: v for k, v in info.items() if k not in ("native", "files")},
                "Embedded build mismatch")
        plist = verify.check_mac_bundle(app, info)
        executable = "MacOS/" + plist["CFBundleExecutable"]
        binary = app.read(verify.MAC + executable)
        require(verify.digest(binary) == info["native"]["adhoc_executable_sha256"],
                "Executable mismatch")
        verify.macho(binary, plist, info["native"]["libraries"])
    return archive, executable, entry["sha256"]


def environment(home):
    # A fresh HOME isolates ProjectDirs. Only the hosted VM isolates OS services.
    return {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8",
            "HOME": str(home), "CFFIXED_USER_HOME": str(home), "TMPDIR": str(home) + "/"}


def observe(child, probe, work):
    deadline = time.monotonic() + 30
    first_seen = None
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise StartupError("App exited during startup")
        result = subprocess.run([probe, str(child.pid)], cwd=work, env=environment(work),
                                timeout=5, **QUIET)
        if result.returncode not in (0, 1):
            raise StartupError("Window probe unavailable")
        now = time.monotonic()
        if result.returncode:
            first_seen = None
        elif first_seen is None:
            first_seen = now
        elif now - first_seen >= 1 and now <= deadline and child.poll() is None:
            return
        time.sleep(0.25)
    raise StartupError("No stable window on the main display within 30 seconds")


def verify_profile(home):
    profile = home / "Library/Application Support" / APP_ID
    if not (profile.is_dir() and profile.resolve() == profile and
            stat.S_IMODE(profile.stat().st_mode) == 0o700 and profile.stat().st_uid == os.getuid()):
        raise StartupError("Missing private startup directory")
    if any(profile.iterdir()):
        raise StartupError("Unattended startup created profile contents")
    return profile.stat()


def require_same_profile(previous, current):
    if not os.path.samestat(previous, current):
        raise StartupError("App replaced the private directory")
    # A file created and removed between observations can leave only a timestamp change.
    if previous.st_mtime_ns != current.st_mtime_ns:
        raise StartupError("App modified the private directory")


def launch_once(binary, probe, work, home):
    child = subprocess.Popen([binary], cwd=home, env=environment(home), **QUIET)
    try:
        observe(child, probe, work)
        original = verify_profile(home)
        if child.poll() is not None:
            raise StartupError("App exited before the end of the check")
        result = subprocess.run([probe, str(child.pid), "--quit", APP_ID, binary],
                                cwd=work, env=environment(work), timeout=5, **QUIET)
        if result.returncode:
            raise StartupError("Could not request normal quit of the verified window")
        try:
            code = child.wait(timeout=20)
        except subprocess.TimeoutExpired:
            raise StartupError("App did not exit after normal quit") from None
        if code != 0:
            raise StartupError("Abnormal exit after normal quit")
        require_same_profile(original, verify_profile(home))
        return original
    finally:
        # Only clean up a failed test. A signal can never count as a successful quit.
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
                raise StartupError("App failed to stop on SIGTERM") from None


def launch(binary, probe, work, check_bundle):
    home = work / "home"
    home.mkdir(mode=0o700)
    original = launch_once(binary, probe, work, home)
    check_bundle()
    require_same_profile(original, verify_profile(home))
    restarted = launch_once(binary, probe, work, home)
    require_same_profile(original, restarted)
    check_bundle()


def main():
    stage = "runner and checkout checks"
    try:
        build = runner()
        stage = "ZIP and manifest verification"
        archive, executable, archive_hash = package(build)
        # Resolve /var and /tmp aliases before passing paths to the app's no-link vault.
        with tempfile.TemporaryDirectory(dir=os.environ["RUNNER_TEMP"]) as tmp:
            work = Path(tmp).resolve(strict=True)
            options = dict(cwd=work, env=environment(work), check=True, **QUIET)
            stage = "extraction and ad-hoc seal verification"
            app = work / "Oblique.app"
            subprocess.run(["/usr/bin/ditto", "-x", "-k", archive, work], timeout=60, **options)

            def check_bundle():
                require(digest(archive) == archive_hash, "ZIP changed during smoke test")
                macos.verify_image(archive, app)

            check_bundle()
            subprocess.run(["/usr/bin/codesign", "--verify", "--strict", app], timeout=30, **options)
            stage = "window probe compilation"
            probe = work / "probe"
            subprocess.run(["/usr/bin/xcrun", "swiftc", ROOT / "qa/mac_launch.swift", "-o", probe],
                           timeout=120, **options)
            stage = "first launch, normal quit, restart and window observation"
            launch(app / "Contents" / executable, probe, work, check_bundle)
        stage = "final ZIP comparison"
        require(digest(archive) == archive_hash, "ZIP changed during smoke test")
    except StartupError as error:
        sys.exit(str(error))
    except Exception:
        # Never forward application output, filenames or native tool diagnostics to Actions.
        sys.exit(f"Apple Silicon package smoke test failed during {stage}")
    print(f"Apple Silicon app ZIP {archive_hash} opened a visible window twice on the same empty private profile"
          " and quit normally both times.")


if __name__ == "__main__":
    main()
