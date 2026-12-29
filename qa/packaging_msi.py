"""Exercise one newly built MSI on a disposable GitHub Windows runner only."""
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from common import ROOT, check_executable, digest, require
from identity import APP_ID


def main():
    expected = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
                "GITHUB_EVENT_NAME": "workflow_dispatch", "RUNNER_OS": "Windows",
                "GITHUB_REPOSITORY": "folzy1092/Oblique", "GITHUB_REF": "refs/heads/main"}
    require(all(os.getenv(k) == v for k, v in expected.items()), "Requires a disposable Actions runner")
    import winreg

    folder = Path(os.environ["LOCALAPPDATA"]) / "Oblique"
    link = Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/Oblique.lnk"
    key = rf"Software\{APP_ID}\Installer"
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key):
            raise RuntimeError("Found an existing installation")
    except FileNotFoundError:
        pass
    require(not folder.exists() and not link.exists(), "Refusing to touch existing files")
    msi, = (ROOT / "dist").glob("*/*-setup.msi")
    manifest, = msi.parent.glob("*-manifest.json")
    metadata = json.loads(manifest.read_text(encoding="utf-8"))
    msi_hash, = [p["sha256"] for p in metadata["files"] if p["file"] == msi.name]
    require(msi_hash == digest(msi) and metadata["source_commit"] == os.environ["GITHUB_SHA"],
            "MSI does not match current build")

    def install(action, *flags):
        subprocess.run(["msiexec.exe", action, msi, "/qn", "/norestart", *flags],
                       check=True, timeout=180)

    exe = folder / "oblique.exe"
    marker = folder / "unmanaged-test-data.txt"
    install("/i")
    try:
        require(link.is_file(), "No Start menu shortcut")
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as handle:
            require(winreg.QueryValueEx(handle, "Build")[0] == metadata["source_commit"],
                    "Wrong per-user registry value")
        require(digest(exe) == metadata["cargo_executable"]["sha256"], "Incorrect installed binary")
        check_executable(exe)
        marker.write_bytes(b"synthetic")
        install("/i", "REINSTALL=ALL", "REINSTALLMODE=vomus")
        require(marker.read_bytes() == b"synthetic", "Repair changed unmanaged data")
        require(digest(exe) == metadata["cargo_executable"]["sha256"], "Incorrect repaired binary")
    finally:
        install("/x")
    require(not link.exists() and not exe.exists(), "Uninstall left program files")
    require(marker.read_bytes() == b"synthetic", "Uninstall changed unmanaged data")
    print("Per-user MSI installation, repair and removal preserved unrelated test data")


if __name__ == "__main__":
    main()
