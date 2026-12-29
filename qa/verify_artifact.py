"""Verify a downloaded development artifact against its GitHub digest and exact Git tree.

Run from a trusted checkout. This inspection never launches downloaded code.
It complements the native OS checks performed by the packaging workflow.
"""
from argparse import ArgumentParser
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import plistlib
import re
import struct
import subprocess
import tarfile
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]


def require(value, message):
    if not value:
        raise ValueError(message)


def digest(data):
    return sha256(data).hexdigest()


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def one(names, suffix):
    found = [name for name in names if name.endswith(suffix)]
    require(len(found) == 1, "Expected one " + suffix)
    return found[0]


def structure(archive):
    entries = archive.infolist()
    require(len(entries) == len(set(archive.namelist())), "Duplicate ZIP entries")
    require(sum(e.file_size for e in entries) < 512 * 1024 * 1024, "ZIP too large")
    require(archive.testzip() is None, "ZIP CRC mismatch")


def macho(data):
    require(data[:8] == bytes.fromhex("cffaedfe0c000001"), "Expected thin arm64 Mach-O")
    count = struct.unpack_from("<I", data, 16)[0]
    cursor = 32
    signatures = []
    for _ in range(count):
        command, size = struct.unpack_from("<II", data, cursor)
        require(size >= 8 and cursor + size <= len(data), "Invalid Mach-O load command")
        if command == 0x1d:  # LC_CODE_SIGNATURE
            offset, length = struct.unpack_from("<II", data, cursor + 8)
            signatures.append(data[offset:offset + length])
        cursor += size
    require(len(signatures) == 1, "Missing or multiple Mach-O code signatures")
    signature = signatures[0]
    magic, length, count = struct.unpack_from(">III", signature)
    require(magic == 0xfade0cc0 and length <= len(signature), "Invalid SuperBlob")
    primary = False
    for i in range(count):
        slot, offset = struct.unpack_from(">II", signature, 12 + 8 * i)
        if slot == 0:
            magic, _, _, flags = struct.unpack_from(">IIII", signature, offset)
            require(magic == 0xfade0c02 and flags & 2, "Expected CS_ADHOC")
            primary = True
    require(primary, "Missing CodeDirectory")
    return "arm64, ad-hoc, no Developer ID"


def pe(data):
    require(data[:2] == b"MZ", "Expected a Windows executable")
    nt = struct.unpack_from("<I", data, 60)[0]
    require(data[nt:nt + 6] == b"PE\0\0\x64\x86", "Expected PE AMD64")
    optional = nt + 24
    require(struct.unpack_from("<H", data, optional)[0] == 0x20b, "Expected PE32+")
    require(struct.unpack_from("<II", data, optional + 112 + 8 * 4) == (0, 0),
            "Unexpected certificate directory")
    return "AMD64, no embedded Authenticode"


def source_archive(data, commit, legacy_crlf):
    prefix = "Oblique-" + commit + "/"
    with tarfile.open(fileobj=BytesIO(data), mode="r:gz") as tar:
        members = [m for m in tar if not m.isdir()]
        require(len(members) < 20000 and sum(m.size for m in members) < 256 * 1024**2,
                "Source too large")
        require(all(m.isfile() and m.name.startswith(prefix) for m in members),
                "Unexpected source entry")
        names = [m.name[len(prefix):] for m in members]
        expected = git("ls-tree", "--name-only", "-rz", commit).decode().strip("\0").split("\0")
        require(sorted(names) == sorted(expected), "Git file list mismatch")
        with tarfile.open(fileobj=BytesIO(git("archive", "--format=tar", commit))) as ref:
            for member, name in zip(members, names):
                body, original = tar.extractfile(member).read(), ref.extractfile(name).read()
                require(body == original or (legacy_crlf and b"\0" not in original and
                        body == original.replace(b"\n", b"\r\n")), "Source content mismatch")


def verify(path, expected_digest, commit, output=None):
    require(re.fullmatch("[0-9a-f]{40}", commit), "Supply a full git commit")
    require(path.stat().st_size < 256 * 1024**2, "Artifact too large")
    data = path.read_bytes()
    require(digest(data) == expected_digest.removeprefix("sha256:"), "GitHub digest mismatch")
    with ZipFile(BytesIO(data)) as archive:
        structure(archive)
        names = archive.namelist()
        require(len(names) == 6 and all(re.fullmatch(r"[A-Za-z0-9_.-]+", n) and
                n not in (".", "..") for n in names), "Unexpected outer ZIP entries")
        files = {n: archive.read(n) for n in names}
    sums = files["SHA256SUMS.txt"].decode().splitlines()
    require(sorted(sums) == sorted(f"{digest(body)}  {name}" for name, body in files.items()
                                   if name != "SHA256SUMS.txt"), "Payload digest mismatch")
    manifest = json.loads(files[one(files, "-manifest.json")])
    git_lock = git("show", commit + ":Cargo.lock")
    lock_hashes = {digest(git_lock)}
    # Early Windows runners checked out text with CRLF. After .gitattributes
    # pins Cargo.lock to LF, only the exact Git digest is valid.
    legacy_crlf = manifest["target"] == "x86_64-pc-windows-msvc" and not git(
        "ls-tree", "--name-only", commit, ".gitattributes")
    if legacy_crlf:
        lock_hashes.add(digest(git_lock.replace(b"\n", b"\r\n")))
    require(manifest["source_commit"] == commit and
            manifest["source_tree"] == git("rev-parse", commit + "^{tree}").decode().strip() and
            manifest["cargo_lock_sha256"] in lock_hashes,
            "Source identity mismatch")
    require(manifest["channel"] == "development" and all(
        manifest[key] is False for key in ("lab", "owner_signed", "updates", "notarized")
    ), "Unexpected development flags")
    require(manifest["app_id"] == "io.github.folzy1092.Oblique", "Unexpected app ID")
    for entry in manifest["files"] + [manifest["source_archive"]]:
        body = files[entry["file"]]
        require(digest(body) == entry["sha256"] and len(body) == entry["bytes"],
                "File metadata mismatch")
    source_archive(files[one(files, "-source.tar.gz")], commit, legacy_crlf)
    target = manifest["target"]
    mac = target == "aarch64-apple-darwin"
    require(mac or target == "x86_64-pc-windows-msvc", "Excluded platform")
    package = one(files, ".app.zip" if mac else "-portable.zip")
    installer = one(files, ".dmg" if mac else "-setup.msi")
    with ZipFile(BytesIO(files[package])) as app:
        structure(app)
        root = "Oblique.app/Contents/Resources/Notices/" if mac else "Oblique/"
        build = json.loads(app.read(root + "BUILD.json"))
        require(all(manifest[k] == v for k, v in build.items()), "Embedded provenance mismatch")
        for name in ("LEGAL", "LICENSE", "AUTHORS.md", "THIRD_PARTY_NOTICES.md",
                     "LICENSE.MawGram", "DEPENDENCY_NOTICES.txt"):
            require(app.read(root + name).strip(), "Missing notices")
        require(app.read(root + "SBOM.cdx.json") == files[one(files, "-sbom.cdx.json")],
                "SBOM mismatch")
        if mac:
            plist = plistlib.loads(app.read("Oblique.app/Contents/Info.plist"))
            require(plist["CFBundleIdentifier"] == manifest["app_id"], "Incorrect bundle ID")
            binary = app.read("Oblique.app/Contents/MacOS/oblique")
            require(digest(binary) == manifest["native"]["adhoc_executable_sha256"],
                    "Ad-hoc binary mismatch")
            description = macho(binary)
            require(files[installer][-512:-508] == b"koly", "Invalid UDIF trailer")
        else:
            binary = app.read("Oblique/oblique.exe")
            require(digest(binary) == manifest["cargo_executable"]["sha256"], "EXE mismatch")
            description = pe(binary)
            require(files[installer][:8] == bytes.fromhex("d0cf11e0a1b11ae1"), "Invalid MSI header")
    if output:
        output.mkdir(mode=0o700, exist_ok=False)
        for name, body in files.items():
            with (output / name).open("xb") as f:
                f.write(body)
    return {"commit": commit, "legacy_crlf": legacy_crlf, "run": manifest["run"], "binary": description,
            "binary_sha256": digest(binary), "archive_sha256": digest(data),
            "installer": installer, "installer_sha256": digest(files[installer])}


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("artifact", type=Path)
    parser.add_argument("sha256")
    parser.add_argument("commit")
    parser.add_argument("--output", type=Path, help="Create a new directory after all checks")
    args = parser.parse_args()
    print(json.dumps(verify(args.artifact, args.sha256, args.commit, args.output), indent=2))
