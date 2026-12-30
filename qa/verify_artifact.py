"""Verify a downloaded development artifact against its GitHub digest and exact Git tree.

Run from a trusted checkout. This inspection never launches downloaded code.
It complements the native OS checks performed by the packaging workflow.
"""
from argparse import ArgumentParser
import gzip
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import plistlib
import re
import stat
import struct
import subprocess
import tarfile
import tomllib
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
REPO = "https://github.com/folzy1092/Oblique"
DOCUMENTS = ("README.md", "LEGAL", "LICENSE", "AUTHORS.md", "THIRD_PARTY_NOTICES.md",
             "docs/LICENSE.MawGram")
MAC = "Oblique.app/Contents/"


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
    require(len(entries) <= 64, "Unexpected ZIP file count")
    require(len(entries) == len(set(archive.namelist())), "Duplicate ZIP entries")
    for entry in entries:
        kind = stat.S_IFMT(entry.external_attr >> 16)
        require(entry.orig_filename == entry.filename and
                kind in (0, stat.S_IFDIR if entry.is_dir() else stat.S_IFREG),
                "Invalid ZIP entry or link")
    require(sum(e.file_size for e in entries) < 512 * 1024 * 1024, "ZIP too large")
    require(archive.testzip() is None, "ZIP CRC mismatch")


def mac_version(number):
    major, minor, patch = number >> 16, (number >> 8) & 255, number & 255
    return f"{major}.{minor}" + (f".{patch}" if patch else "")


def load_path(command, header):
    require(len(command) > header and struct.unpack_from("<I", command, 8)[0] == header,
            "Invalid load path offset")
    path, nul, padding = command[header:].partition(b"\0")
    require(nul and not padding.strip(b"\0"), "Invalid load path")
    return path.decode("ascii")


def macho(data, plist, libraries):
    require(len(data) >= 32 and data[:8] == bytes.fromhex("cffaedfe0c000001"),
            "Expected thin arm64 Mach-O")
    subtype, kind, count, nbytes = struct.unpack_from("<4I", data, 8)
    require((subtype, kind) == (0, 2), "Expected generic arm64 executable")
    require(count <= 4096 and count * 8 <= nbytes <= len(data) - 32, "Invalid Mach-O command table")
    cursor = 32
    end = cursor + nbytes
    signature = None
    versions = []
    imports = []
    loaders = []
    for _ in range(count):
        require(cursor + 8 <= end, "Short Mach-O command table")
        command, size = struct.unpack_from("<II", data, cursor)
        require(size >= 8 and size % 8 == 0 and cursor + size <= end, "Invalid Mach-O load command")
        body = data[cursor:cursor + size]
        if command == 0x32:  # LC_BUILD_VERSION
            require(size >= 24, "Missing Mach-O build version")
            platform, minimum, sdk, tools = struct.unpack_from("<4I", body, 8)
            require(platform == 1 and size == 24 + tools * 8 and sdk >= minimum >= (11 << 16),
                    "Expected macOS deployment target and SDK")
            versions.append(mac_version(minimum))
        elif command == 0xe:  # LC_LOAD_DYLINKER
            loaders.append(load_path(body, 12))
        elif command in (0xc, 0x80000018, 0x8000001f, 0x20, 0x80000023):
            # Normal, weak, re-exported, lazy and upward dylibs.
            path = load_path(body, 24)
            require(path.startswith(("/System/Library/", "/usr/lib/")) and
                    all(p not in ("", ".", "..") for p in path.split("/")[1:]),
                    "Unexpected non-system library")
            imports.append(path)
        elif command in (0x8000001c, 0x27):  # LC_RPATH, LC_DYLD_ENVIRONMENT
            raise ValueError("Unexpected dynamic loader override")
        elif command == 0x1d:  # LC_CODE_SIGNATURE
            require(size == 16 and signature is None, "Invalid or duplicate signature command")
            offset, length = struct.unpack_from("<II", body, 8)
            require(end <= offset and length >= 12 and offset + length <= len(data),
                    "Invalid signature bounds")
            signature = data[offset:offset + length]
        cursor += size
    require(cursor == end, "Incorrect Mach-O command length")
    require(versions == [plist.get("LSMinimumSystemVersion")], "Deployment target mismatch")
    require(loaders == ["/usr/lib/dyld"], "Unexpected dynamic loader")
    require(imports and imports == libraries, "Mach-O library inventory mismatch")
    require(signature is not None, "Missing Mach-O code signature")
    check_adhoc(signature, plist["CFBundleIdentifier"])
    return "arm64, ad-hoc, no Developer ID"


def check_adhoc(signature, identifier):
    # Inspect metadata only. Native codesign verifies the complete local seal.
    magic, length, count = struct.unpack_from(">III", signature)
    require(magic == 0xfade0cc0 and count <= 64 and 12 + 8 * count <= length <= len(signature),
            "Invalid SuperBlob")
    primary = False
    for i in range(count):
        slot, offset = struct.unpack_from(">II", signature, 12 + 8 * i)
        require(12 + 8 * count <= offset <= length - 8, "Invalid signature slot")
        magic, size = struct.unpack_from(">II", signature, offset)
        require(8 <= size <= length - offset, "Invalid signature blob size")
        if slot == 0:
            require(not primary and magic == 0xfade0c02 and size >= 44, "Invalid CodeDirectory")
            flags, _, start = struct.unpack_from(">III", signature, offset + 12)
            require(flags & 2, "Expected CS_ADHOC")
            require(44 <= start < size and
                    signature.startswith(identifier.encode() + b"\0", offset + start, offset + size),
                    "CodeDirectory identifier mismatch")
            primary = True
        elif slot == 0x10000:
            require(magic == 0xfade0b01 and size == 8, "Unexpected CMS signature")
    require(primary, "Missing CodeDirectory")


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
    # Recreate the trusted tar stream first. Limit decompression to that size
    # and never parse potentially hostile tar headers or extract to disk.
    reference = git("-c", f"core.autocrlf={'true' if legacy_crlf else 'false'}",
                    "-c", "core.eol=lf", "-c", "tar.umask=0002",
                    "archive", "--format=tar", f"--prefix={prefix}", commit)
    require(len(reference) < 256 * 1024**2, "Source too large")
    with gzip.GzipFile(fileobj=BytesIO(data)) as archive:
        require(archive.read(len(reference) + 1) == reference, "Source content mismatch")
    with tarfile.open(fileobj=BytesIO(reference), mode="r:") as tar:
        members = [m for m in tar if not m.isdir()]
        require(len(members) < 20000 and all(m.isfile() and m.name.startswith(prefix)
                                            for m in members), "Unexpected source entry")
        names = [m.name[len(prefix):] for m in members]
        expected = git("ls-tree", "--name-only", "-rz", commit).decode().strip("\0").split("\0")
        require(sorted(names) == sorted(expected), "Git file list mismatch")
        return {name: tar.extractfile(prefix + name).read()
                for name in (*DOCUMENTS, "Cargo.toml", "Cargo.lock")}


def package_layout(app, mac):
    root = MAC + "Resources/Notices/" if mac else "Oblique/"
    names = {root + Path(name).name for name in DOCUMENTS}
    names.update(root + name for name in ("BUILD.json", "SBOM.cdx.json", "DEPENDENCY_NOTICES.txt"))
    if mac:
        names.add("Oblique.app/")
        names.update(MAC + name for name in (
            "", "_CodeSignature/", "_CodeSignature/CodeResources", "Info.plist",
            "MacOS/", "MacOS/oblique", "Resources/", "Resources/Oblique.icns", "Resources/Notices/"))
    else:
        names.add("Oblique/oblique.exe")
    require(set(app.namelist()) == names, "Unexpected application package layout")
    if mac:
        mode = app.getinfo(MAC + "MacOS/oblique").external_attr >> 16
        require(stat.S_ISREG(mode) and mode & stat.S_IXUSR and not mode & 0o7022,
                "Unsafe or missing Mac executable permissions")
    return root


def check_sbom(data, notices, manifest, lock):
    sbom = json.loads(data)
    root = sbom["metadata"]["component"]
    require(sbom["bomFormat"] == "CycloneDX" and sbom["specVersion"] == "1.6" and
            root["type"] == "application" and root["name"] == "oblique" and
            root["version"] == manifest["version"] and root["properties"] == [
                {"name": "oblique:target", "value": manifest["target"]},
                {"name": "oblique:source-commit", "value": manifest["source_commit"]}],
            "SBOM identity mismatch")
    locked = {(p["name"], p["version"]): p for p in tomllib.loads(lock.decode())["package"]}
    records = set()
    expected = []
    for item in [root, *sbom["components"]]:
        name, version = item["name"], item["version"]
        ref = f"pkg:cargo/{name}@{version}"
        require(item["bom-ref"] == ref and ref not in records and (name, version) in locked,
                "Unexpected or duplicate SBOM component")
        records.add(ref)
        package = locked[name, version]
        if "source" not in package:
            require(item["externalReferences"] == [{"type": "vcs", "url": manifest["source"]}],
                    "Workspace source mismatch")
            continue
        url = f"https://crates.io/api/v1/crates/{name}/{version}/download"
        checksum = package["checksum"]
        require(package["source"] == "registry+https://github.com/rust-lang/crates.io-index" and
                item["purl"] == ref and item["externalReferences"] == [{
                    "type": "distribution", "url": url,
                    "hashes": [{"alg": "SHA-256", "content": checksum}]}], "Registry source mismatch")
        expression = item["licenses"][0]["expression"]
        expected.append(f"=== {name} {version} | {expression} ===\n{url}\nSHA-256 {checksum}".encode())
    sections = re.split(rb"(?=^=== [^\n]+ ===\n)", notices, flags=re.M)[1:]
    headers = [section.split(b"\n", 3) for section in sections]
    require(expected and all(len(fields) == 4 and fields[3].strip().startswith(b"--- ")
                             for fields in headers) and
            sorted(b"\n".join(fields[:3]) for fields in headers) == sorted(expected),
            "Crate notice inventory mismatch")
    for fields in headers:
        parts = re.split(rb"^--- [^\n]+ ---\n", fields[3], flags=re.M)
        require(len(parts) > 1 and not parts[0].strip() and all(p.strip() for p in parts[1:]),
                "Empty crate notice")
    require(sbom["metadata"].get("properties") == [
        {"name": "oblique:dependency-notices-sha256", "value": digest(notices)}
    ], "Crate notice digest mismatch")
    require(sorted(d["ref"] for d in sbom["dependencies"]) == sorted(records) and
            all(set(d["dependsOn"]) <= records for d in sbom["dependencies"]),
            "SBOM dependency mismatch")


def check_documents(app, root, manifest, source, sbom):
    build = json.loads(app.read(root + "BUILD.json"))
    require(build == {k: v for k, v in manifest.items() if k not in ("files", "native")},
            "Embedded provenance mismatch")
    for name in DOCUMENTS:
        require(source[name].strip() and app.read(root + Path(name).name) == source[name],
                "Packaged document mismatch")
    require(app.read(root + "SBOM.cdx.json") == sbom, "SBOM mismatch")
    check_sbom(sbom, app.read(root + "DEPENDENCY_NOTICES.txt"), manifest, source["Cargo.lock"])


def check_mac_bundle(app, manifest):
    plist = plistlib.loads(app.read(MAC + "Info.plist"))
    require(plist["CFBundleIdentifier"] == manifest["app_id"] and
            plist["CFBundleExecutable"] == "oblique" and
            plist.get("CFBundlePackageType") == "APPL" and
            plist.get("CFBundleIconFile") == "Oblique.icns" and
            plist.get("CFBundleShortVersionString") == manifest["version"].split("-")[0] and
            plist.get("NSHighResolutionCapable") is True and
            plist["CFBundleVersion"] == manifest["native"]["bundle_version"] and
            plist["ObliqueSourceCommit"] == manifest["source_commit"] and
            plist["ObliqueDevelopmentVersion"] == manifest["version"] and
            "CFBundleURLTypes" not in plist, "Incorrect bundle identity")
    resources = plistlib.loads(app.read(MAC + "_CodeSignature/CodeResources"))["files2"]
    expected = {n[len(MAC):]: sha256(app.read(n)).digest() for n in app.namelist()
                if n.startswith(MAC + "Resources/") and not n.endswith("/")}
    require({name: record["hash2"] for name, record in resources.items()} == expected,
            "Bundle resource mismatch")
    return plist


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
    manifest_name = one(files, "-manifest.json")
    manifest = json.loads(files[manifest_name])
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
    require(manifest["app_id"] == "io.github.folzy1092.Oblique" and
            manifest["source"] == f"{REPO}/tree/{commit}" and
            re.fullmatch(re.escape(REPO) + r"/actions/runs/[1-9][0-9]*", manifest["run"]),
            "Unexpected project identity")
    payloads = files.keys() - {manifest_name, "SHA256SUMS.txt"}
    require(sorted(p["file"] for p in manifest["files"]) == sorted(payloads) and
            manifest["source_archive"] in manifest["files"] and
            manifest["source_archive"]["file"] == one(files, "-source.tar.gz"),
            "Incomplete manifest")
    for entry in manifest["files"]:
        body = files[entry["file"]]
        require(digest(body) == entry["sha256"] and len(body) == entry["bytes"],
                "File metadata mismatch")
    source = source_archive(files[one(files, "-source.tar.gz")], commit,
                            legacy_crlf and manifest["cargo_lock_sha256"] != digest(git_lock))
    target = manifest["target"]
    mac = target == "aarch64-apple-darwin"
    require(mac or target == "x86_64-pc-windows-msvc", "Excluded platform")
    platform = "macos-arm64" if mac else "windows-x64"
    package_info = tomllib.loads(source["Cargo.toml"].decode())["workspace"]["package"]
    version = package_info["version"]
    require(manifest["version"] == version and manifest["platform"] == platform and
            manifest["architecture"] == target.split("-")[0] and
            manifest["cargo_lock_sha256"] == digest(source["Cargo.lock"]) and
            f"host: {target}" in manifest["rustc"].splitlines(), "Build target mismatch")
    prefix = f"Oblique-{version}-{platform}-{commit[:12]}-dev-unsigned"
    suffixes = (".app.zip", ".dmg") if mac else ("-portable.zip", "-setup.msi")
    require(set(files) == {"SHA256SUMS.txt"} | {prefix + s for s in
            (*suffixes, "-manifest.json", "-source.tar.gz", "-sbom.cdx.json")},
            "Unexpected development artifact names")
    package = one(files, ".app.zip" if mac else "-portable.zip")
    installer = one(files, ".dmg" if mac else "-setup.msi")
    with ZipFile(BytesIO(files[package])) as app:
        structure(app)
        root = package_layout(app, mac)
        check_documents(app, root, manifest, source, files[one(files, "-sbom.cdx.json")])
        if mac:
            plist = check_mac_bundle(app, manifest)
            binary = app.read(MAC + "MacOS/oblique")
            require(digest(binary) == manifest["native"]["adhoc_executable_sha256"],
                    "Ad-hoc binary mismatch")
            description = macho(binary, plist, manifest["native"]["libraries"])
            require(files[installer][-512:-508] == b"koly", "Invalid UDIF trailer")
        else:
            binary = app.read("Oblique/oblique.exe")
            require(manifest["cargo_executable"] == {"file": "oblique.exe", "bytes": len(binary),
                    "sha256": digest(binary)}, "EXE mismatch")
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
