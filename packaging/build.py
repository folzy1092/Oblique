"""Create development packages from a clean, native Oblique checkout. Python 3.11+."""
import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import tomllib

sys.dont_write_bytecode = True

from common import ROOT, digest, output, require, run, write_json
from identity import APP_ID, Build, REPOSITORY, TARGETS
import linux
import macos
import notices
import windows


def clean_commit():
    require(not output("git", "status", "--porcelain=v1", "--untracked-files=normal"),
            "Commit source changes before packaging")
    commit = output("git", "rev-parse", "HEAD")
    require(os.environ.get("GITHUB_SHA", commit) == commit, "Unexpected GitHub checkout")
    return commit


def identify(requested):
    rust = dict(line.split(": ", 1) for line in output("rustc", "-vV").splitlines() if ": " in line)
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))
    require(rust["release"] == toolchain["toolchain"]["channel"], "Unexpected Rust toolchain")
    native, = [key for key in TARGETS if TARGETS[key] == rust["host"]]
    require(not requested or native == requested, "Wrong platform for this runner")
    machine = platform.machine().lower().replace("amd64", "x86_64").replace("arm64", "aarch64")
    require(rust["host"].startswith(machine + "-"), "Cross-compilation is not supported")
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    package = manifest["workspace"]["package"]
    require(package["repository"] == REPOSITORY, "Unexpected repository identity")
    return Build(package["version"], native, clean_commit(), int(output("git", "show", "-s", "--format=%ct")))


def compile_client(build, work):
    # Resolve and download locked crates first. Compile with registry access disabled.
    metadata = json.loads(output("cargo", "metadata", "--format-version", "1", "--locked",
                                 "--filter-platform", build.target))
    command = ["cargo", "rustc", "--frozen", "--release", "--no-default-features",
               "--package", "oblique", "--bin", "oblique", "--message-format=json-render-diagnostics"]
    if build.platform == "windows-x64":
        command.extend(["--", "-C", f"link-arg={windows.resources(build, work)}"])
    stream = subprocess.check_output(command, cwd=ROOT)
    compiled = set()
    executable = None
    for line in stream.splitlines():
        record = json.loads(line)
        if record["reason"] != "compiler-artifact":
            continue
        compiled.add(record["package_id"])
        if record["target"]["name"] == "oblique" and record.get("executable"):
            require("lab" not in record["features"], "Lab cannot be packaged")
            executable = Path(record["executable"])
    require(executable is not None and executable.is_file(), "Cargo produced no Oblique executable")
    return executable, metadata, compiled


def check_architecture(path, build):
    with path.open("rb") as binary:
        header = binary.read(64)
        if build.platform == "windows-x64":
            binary.seek(int.from_bytes(header[60:64], "little"))
            require(header[:2] == b"MZ" and binary.read(6) == b"PE\0\0\x64\x86", "Expected x64 PE")
        elif build.platform == "linux-x64":
            require(header[:6] == b"\x7fELF\x02\x01" and header[18:20] == b"\x3e\0", "Expected x64 ELF")
        # macOS additionally validates lipo output and linked system libraries.


def file_record(path):
    return {"file": path.name, "sha256": digest(path), "bytes": path.stat().st_size}


def checksums(folder):
    entries = [f"{digest(p)}  {p.name}\n" for p in sorted(folder.iterdir())]
    (folder / "SHA256SUMS.txt").write_text("".join(entries), encoding="ascii", newline="\n")


def package(build, work, out):
    binary, metadata, compiled = compile_client(build, work)
    check_architecture(binary, build)
    source = out / f"{build.prefix}-source.tar.gz"
    run("git", "archive", "--format=tar.gz", f"--prefix=Oblique-{build.commit}/",
        f"--output={source}", build.commit)
    info = {
        "app_id": APP_ID, "version": build.version, "channel": "development",
        "owner_signed": False, "notarized": False, "updates": False, "lab": False,
        "platform": build.platform, "architecture": build.target.split("-")[0], "target": build.target,
        "source_commit": build.commit, "source_tree": output("git", "rev-parse", "HEAD^{tree}"),
        "source": f"{REPOSITORY}/tree/{build.commit}", "source_archive": file_record(source),
        "cargo_lock_sha256": digest(ROOT / "Cargo.lock"), "cargo_executable": file_record(binary),
        "rustc": output("rustc", "-vV"), "cargo": output("cargo", "--version"),
        "python": platform.python_version(), "system": platform.system() + " " + platform.release(),
    }
    if os.environ.get("GITHUB_RUN_ID", "").isdigit():
        info["run"] = f"{REPOSITORY}/actions/runs/{os.environ['GITHUB_RUN_ID']}"
    docs = work / "docs"
    notices.generate(docs, build, metadata, compiled)
    write_json(docs / "BUILD.json", info)
    shutil.copyfile(docs / "SBOM.cdx.json", out / f"{build.prefix}-sbom.cdx.json")
    target = {"windows-x64": windows, "macos-arm64": macos, "macos-intel": macos, "linux-x64": linux}
    info["native"] = target[build.platform].package(build, binary, docs, work, out)
    info["files"] = [file_record(p) for p in sorted(out.iterdir())]
    write_json(out / f"{build.prefix}-manifest.json", info)
    checksums(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=TARGETS, help="Fail if this host does not match")
    build = identify(parser.parse_args().platform)
    dist = ROOT / "dist"
    destination = dist / build.prefix
    require(not dist.is_symlink() and not destination.exists(), "Refusing to replace output")
    dist.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dist) as tmp:
        work = Path(tmp)
        out = work / "out"
        out.mkdir()
        package(build, work, out)
        require(clean_commit() == build.commit, "Source changed while building")
        out.rename(destination)
    path = destination.relative_to(ROOT).as_posix()
    print(f"Built unsigned development packages in {path}")
    if os.environ.get("GITHUB_ACTIONS") == "true":
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as handle:
            print(f"directory={path}", file=handle)


if __name__ == "__main__":
    main()
