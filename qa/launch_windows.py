# SPDX-License-Identifier: GPL-3.0-or-later
"""Open only this hosted build's release executable with no arguments."""
import ctypes as C
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import time
import tomllib
from uuid import UUID
from zipfile import ZipFile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from common import ROOT, digest, require
from identity import APP_ID, Build, REPOSITORY
import verify_artifact as verify

REPO = REPOSITORY.removeprefix("https://github.com/")
EXPECTED = {
    "RUNNER_ENVIRONMENT": "github-hosted", "RUNNER_OS": "Windows", "RUNNER_ARCH": "X64",
    "GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": REPO, "GITHUB_REF": "refs/heads/main",
    "GITHUB_EVENT_NAME": "workflow_dispatch",
    "GITHUB_WORKFLOW_REF": f"{REPO}/.github/workflows/native.yml@refs/heads/main",
}


def eligible(env):
    return (all(env.get(k) == v for k, v in EXPECTED.items())
            and bool(re.fullmatch("[0-9a-f]{40}", env.get("GITHUB_SHA", "")))
            and env["GITHUB_SHA"] == env.get("GITHUB_WORKFLOW_SHA")
            and bool(re.fullmatch("[1-9][0-9]*", env.get("GITHUB_RUN_ID", ""))))


def package(build):
    folder = ROOT / "dist" / build.prefix
    archive = folder / f"{build.prefix}-portable.zip"
    manifest = folder / f"{build.prefix}-manifest.json"
    require(all(p.is_file() and p.resolve(strict=True) == p for p in (archive, manifest)),
            "Expected local build files")
    metadata = json.loads(manifest.read_bytes())
    require(metadata["source_commit"] == build.commit and metadata["app_id"] == APP_ID
            and metadata["source"] == f"{REPOSITORY}/tree/{build.commit}"
            and metadata["run"] == f"{REPOSITORY}/actions/runs/{os.environ['GITHUB_RUN_ID']}"
            and metadata["cargo_lock_sha256"] == digest(ROOT / "Cargo.lock")
            and metadata["version"] == build.version and metadata["platform"] == build.platform
            and metadata["architecture"] == "x86_64" and metadata["target"] == build.target
            and metadata["channel"] == "development" and all(metadata[k] is False for k in
                ("lab", "updates", "notarized", "owner_signed")), "Wrong package identity")

    entry, = [p for p in metadata["files"] if p["file"] == archive.name]
    require(archive.stat().st_size == entry["bytes"] and digest(archive) == entry["sha256"],
            "Wrong portable archive")
    with ZipFile(archive) as bundle:
        verify.structure(bundle)
        root = verify.package_layout(bundle, False)
        require(json.loads(bundle.read(root + "BUILD.json")) ==
                {k: v for k, v in metadata.items() if k not in ("native", "files")},
                "Embedded build mismatch")
        member = bundle.getinfo(root + "oblique.exe")
        require(0 < member.file_size == metadata["cargo_executable"]["bytes"] < 200_000_000,
                "Unexpected executable length")
        binary = bundle.read(member)
    require(metadata["cargo_executable"] == {
        "file": "oblique.exe", "bytes": len(binary), "sha256": verify.digest(binary)},
            "Wrong released executable")
    verify.pe(binary)
    # The release client is a Windows GUI executable, never a console build or DLL.
    nt = int.from_bytes(binary[60:64], "little")
    flags = int.from_bytes(binary[nt + 22:nt + 24], "little")
    require(flags & 0x2002 == 2 and binary[nt + 92:nt + 94] == b"\x02\x00",
            "Expected a Windows GUI executable")
    return binary


def known_local_app_data():
    # Match dirs-sys: ask the shell for the current token's FOLDERID_LocalAppData.
    folder_id = UUID("f1b32785-6fba-4fcf-9d55-7b8e7f157091")
    guid = (C.c_ubyte * 16).from_buffer_copy(folder_id.bytes_le)
    get_path = C.WinDLL("shell32").SHGetKnownFolderPath
    get_path.argtypes = [C.c_void_p, C.c_uint32, C.c_void_p, C.POINTER(C.c_wchar_p)]
    get_path.restype = C.c_long
    free = C.WinDLL("ole32").CoTaskMemFree
    free.argtypes = [C.c_void_p]
    free.restype = None
    result = C.c_wchar_p()
    try:
        require(get_path(C.byref(guid), 0, None, C.byref(result)) == 0 and result.value,
                "Cannot determine the current Windows profile")
        local = Path(result.value)
    finally:
        free(result)
    drive_type = C.WinDLL("kernel32").GetDriveTypeW
    drive_type.argtypes = [C.c_wchar_p]
    drive_type.restype = C.c_uint
    require(local.is_absolute() and re.fullmatch("[A-Za-z]:", local.drive)
            and drive_type(local.anchor) == 3, "Expected a fixed local drive")
    return local


def check_profile(local, created, previous=None):
    require(local == Path(os.environ["LOCALAPPDATA"]) and local.is_dir()
            and local.resolve(strict=True) == local, "Unexpected local app data directory")
    parent = local / "folzy1092" / "Oblique"
    data = parent / "data"
    for path in (parent.parent, parent, data):
        try:
            info = path.lstat()
        except FileNotFoundError:
            require(not created, "Missing startup directory")
            return
        require(stat.S_ISDIR(info.st_mode) and
                not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT,
                "Unexpected profile link or file")
        if path == parent:
            require(created, "Existing profile, skipping launch")
    require(list(parent.iterdir()) == [data] and not any(data.iterdir()),
            "Unexpected profile contents")
    if previous is not None:
        require(os.path.samestat(previous, info), "App replaced the private directory")
        # A file created and removed between observations can leave only a timestamp change.
        require(previous.st_mtime_ns == info.st_mtime_ns, "App modified the private directory")
    return info  # lstat of the empty data directory


def own_window(pid, close=False):
    # Inspect only the visible window owned by the exact launched PID.
    from ctypes import wintypes as W
    user = C.WinDLL("user32", use_last_error=True)
    callback = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
    user.EnumWindows.argtypes = [callback, W.LPARAM]
    user.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
    user.IsWindowVisible.argtypes = user.IsHungAppWindow.argtypes = [W.HWND]
    user.GetWindowTextW.argtypes = [W.HWND, W.LPWSTR, C.c_int]
    user.GetClientRect.argtypes = [W.HWND, C.POINTER(W.RECT)]
    user.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
    found = False

    def request_close(hwnd, thread):
        # A handle can go stale while we inspect the window. Recheck both
        # process and thread immediately before posting WM_CLOSE.
        owner = W.DWORD()
        return (user.GetWindowThreadProcessId(hwnd, C.byref(owner)) == thread
                and owner.value == pid and bool(user.PostMessageW(hwnd, 0x0010, 0, 0)))

    @callback
    def visit(hwnd, _):
        nonlocal found
        owner = W.DWORD()
        thread = user.GetWindowThreadProcessId(hwnd, C.byref(owner))
        if not thread or owner.value != pid or not user.IsWindowVisible(hwnd):
            return True
        title = C.create_unicode_buffer(128)
        user.GetWindowTextW(hwnd, title, len(title))
        if title.value == "Не удалось открыть Oblique":
            # This exact dialog belongs to the newly launched child only.
            request_close(hwnd, thread)
            return False
        box = W.RECT()
        if (title.value == "Oblique" and not user.IsHungAppWindow(hwnd)
                and user.GetClientRect(hwnd, C.byref(box)) and box.right >= 360 and box.bottom >= 300):
            found = not close or request_close(hwnd, thread)
            return False
        return True

    user.EnumWindows(visit, 0)
    return found


def probe(exe, mesa, local):
    env = {k: os.environ[k] for k in (
        "SYSTEMROOT", "WINDIR", "PATH", "COMSPEC", "TMP", "TEMP",
        "APPDATA", "LOCALAPPDATA", "USERPROFILE") if k in os.environ}
    if mesa:
        env["GALLIUM_DRIVER"] = "llvmpipe"
    child = subprocess.Popen([exe], cwd=exe.parent, env=env, stdin=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            code = child.poll()
            if code is not None:
                # main.rs reserves 1 for run_native failure and 2 for preflight
                # failure. Never mask a clean premature exit or crash with Mesa.
                require(code == 1 and not mesa, f"Unexpected early exit, code {code}")
                return False
            if own_window(child.pid):
                original = check_profile(local, created=True)
                time.sleep(2)
                check_profile(local, created=True, previous=original)
                require(child.poll() is None and own_window(child.pid, close=True),
                        "Window did not stay responsive")
                require(child.wait(timeout=20) == 0, "Nonzero exit after window close")
                check_profile(local, created=True, previous=original)
                print("Release window visible, responsive and closed normally.",
                      "Software GL requested." if mesa else "Host graphics.")
                return True
            time.sleep(0.2)
        raise TimeoutError("No responsive Oblique window")
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=10)


def check_windows(exe, local, mesa, hashes):
    def check_files():
        require(exe.parent.resolve(strict=True) == exe.parent and
                {p.name for p in exe.parent.iterdir()} == set(hashes), "Unexpected launch files")
        for name, expected in hashes.items():
            path = exe.parent / name
            info = path.lstat()
            require(stat.S_ISREG(info.st_mode) and
                    not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
                    and digest(path) == expected, "Launch file changed")

    check_files()
    check_profile(local, created=mesa)
    success = probe(exe, mesa, local)
    original = check_profile(local, created=True)
    check_files()
    if not success:
        return False
    check_profile(local, created=True, previous=original)
    require(probe(exe, mesa, local), "Failed to reopen the same empty profile")
    check_files()
    check_profile(local, created=True, previous=original)
    print("Restart preserved the same empty profile.")
    return True


def main():
    require(os.name == "nt" and eligible(os.environ), "Only the hosted Windows build can run this")
    require(sys.argv[1:] in ([], ["--mesa"]), "Unknown test mode")
    mesa = bool(sys.argv[1:])
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    binary = package(Build(version, "windows-x64", os.environ["GITHUB_SHA"], 0))
    with tempfile.TemporaryDirectory() as work:
        exe = Path(work).resolve(strict=True) / "oblique.exe"
        exe.write_bytes(binary)
        hashes = {exe.name: verify.digest(binary)}
        if mesa:
            for library in ("opengl32.dll", "libgallium_wgl.dll"):
                src = Path(os.environ["RUNNER_TEMP"]) / "oblique-ci-gl" / library
                payload = src.read_bytes()
                hashes[library] = verify.digest(payload)
                (exe.parent / library).write_bytes(payload)
        local = known_local_app_data()
        if not check_windows(exe, local, mesa, hashes):
            print("::warning::Native window startup returned 1. Retrying with the pinned software driver.")
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
                print("fallback=true", file=out)


if __name__ == "__main__":
    main()
