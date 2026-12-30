# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise one newly built MSI on a disposable GitHub Windows runner only."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib
from zipfile import ZipFile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from common import ROOT, check_executable, digest, require
from identity import APP_ID
import verify_artifact as verify
import launch_windows


def main():
    require(os.name == "nt" and launch_windows.eligible(os.environ),
            "Requires the hosted Windows packaging job")
    import winreg

    folder = Path(os.environ["LOCALAPPDATA"]) / "Oblique"
    link = Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/Oblique.lnk"
    key = rf"Software\{APP_ID}\Installer"
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key):
            raise RuntimeError("Found an existing installation")
    except FileNotFoundError:
        pass
    require(not os.path.lexists(folder) and not os.path.lexists(link), "Refusing to touch existing files")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    build = launch_windows.Build(version, "windows-x64", os.environ["GITHUB_SHA"], 0)
    launch_windows.package(build)
    artifacts = ROOT / "dist" / build.prefix
    msi = artifacts / f"{build.prefix}-setup.msi"
    require(msi.is_file() and msi.resolve(strict=True) == msi, "Expected this build's local MSI")
    manifest = artifacts / f"{build.prefix}-manifest.json"
    portable = artifacts / f"{build.prefix}-portable.zip"
    metadata = json.loads(manifest.read_text(encoding="utf-8"))
    require(metadata["source_commit"] == os.environ["GITHUB_SHA"], "Unexpected source commit")
    for artifact in (msi, portable):
        entry, = [p for p in metadata["files"] if p["file"] == artifact.name]
        require(artifact.stat().st_size == entry["bytes"] and entry["sha256"] == digest(artifact),
                "Artifact does not match current build")
    with ZipFile(portable) as archive:
        verify.structure(archive)
        root = verify.package_layout(archive, False)
        owned = {name.removeprefix(root): verify.digest(archive.read(name))
                 for name in archive.namelist()}
    require(owned["oblique.exe"] == metadata["cargo_executable"]["sha256"], "Incorrect portable binary")

    def install(action, *flags):
        subprocess.run(["msiexec.exe", action, msi, "/qn", "/norestart", *flags],
                       check=True, timeout=180)

    def check_installed(extra):
        require({p.name for p in folder.iterdir()} == set(owned) | extra, "Unexpected installed files")
        for name, checksum in owned.items():
            path = folder / name
            require(path.is_file() and not path.is_symlink() and digest(path) == checksum,
                    f"Installed file mismatch: {name}")
        require(link.is_file(), "No Start menu shortcut")
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as handle:
            require(winreg.QueryValueEx(handle, "Build")[0] == metadata["source_commit"],
                    "Wrong per-user registry value")

    marker = folder / "unmanaged-test-data.txt"
    saved = folder / "unmanaged-original-readme.txt"
    unmanaged = {marker.name, saved.name}
    install("/i")
    try:
        check_installed(set())
        check_executable(folder / "oblique.exe")
        with marker.open("xb") as handle:
            handle.write(b"synthetic")
        # Move only the just-verified MSI document aside. Repair must restore the missing file.
        (folder / "README.md").rename(saved)
        install("/i", "REINSTALL=ALL", "REINSTALLMODE=vomus")
        check_installed(unmanaged)
        require(marker.read_bytes() == b"synthetic", "Repair changed unmanaged data")
        require(digest(saved) == owned["README.md"], "Repair changed the saved document")
    finally:
        install("/x")
    require(not os.path.lexists(link) and {p.name for p in folder.iterdir()} == unmanaged,
            "Uninstall left program files or changed unrelated files")
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as handle:
            winreg.QueryValueEx(handle, "Build")
            raise RuntimeError("Uninstall left the per-user registry marker")
    except FileNotFoundError:
        pass
    require(marker.read_bytes() == b"synthetic", "Uninstall changed unmanaged data")
    require(digest(saved) == owned["README.md"], "Uninstall changed the saved document")
    print(f"Verified {len(owned)} MSI files, missing-file repair and cleanup with unmanaged data intact")


if __name__ == "__main__":
    main()
