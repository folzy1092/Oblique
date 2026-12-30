"""Offline platform-independent packaging invariants. No installer is executed."""
import gzip
import io
import json
from pathlib import Path
import plistlib
import re
import struct
import sys
import tarfile
import tempfile
import tomllib
import unittest
from xml.etree import ElementTree
from zipfile import ZipFile, ZipInfo

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from build import check_architecture, checksums
from common import ROOT, digest
from identity import APP_ID, TARGETS, Build, ico, pixel, png
import macos
import notices
import verify_artifact as verify
import windows

COMMIT = "18" * 20
EXAMPLE = Build("0.1.0-alpha.1", "windows-x64", COMMIT, 1790000000)
SYSTEM_LIB = "/usr/lib/libSystem.B.dylib"


def mac_fixture(platform=1, library=SYSTEM_LIB, loader="/usr/lib/dyld", extra=b"", flags=2):
    """Minimal metadata fixture. No program code or working signature."""
    def path_command(tag, header, path):
        name = path.encode() + b"\0"
        size = (header + len(name) + 7) & ~7
        return (struct.pack("<III", tag, size, header) + bytes(header - 12) + name).ljust(size, b"\0")

    identity = APP_ID.encode() + b"\0"
    directory = struct.pack(">6I", 0xfade0c02, 44 + len(identity), 0x20001, flags, 0, 44)
    directory += bytes(20) + identity
    signature = struct.pack(">5I", 0xfade0cc0, 20 + len(directory), 1, 0, 20) + directory
    commands = (struct.pack("<6I", 0x32, 24, platform, 11 << 16, 15 << 16, 0) +
                path_command(0xe, 12, loader) + path_command(0xc, 24, library) + extra)
    commands += struct.pack("<4I", 0x1d, 16, 32 + len(commands) + 16, len(signature))
    header = struct.pack("<8I", 0xfeedfacf, 0x100000c, 0, 2, 4 + bool(extra), len(commands), 0, 0)
    return header + commands + signature


class ArtifactRules(unittest.TestCase):
    def test_macos_architecture_deployment_and_dependencies(self):
        plist = {"LSMinimumSystemVersion": "11.0", "CFBundleIdentifier": APP_ID}
        data = mac_fixture()
        self.assertIn("arm64", verify.macho(data, plist, [SYSTEM_LIB]))
        for binary, info, imports, error in [
                (data[:8] + bytes([2]) + data[9:], plist, [SYSTEM_LIB], "generic arm64"),
                (data[:12] + bytes([6]) + data[13:], plist, [SYSTEM_LIB], "executable"),
                (mac_fixture(platform=2), plist, [SYSTEM_LIB], "macOS deployment"),
                (data, {**plist, "LSMinimumSystemVersion": "14.0"}, [SYSTEM_LIB], "Deployment"),
                (data, {}, [SYSTEM_LIB], "Deployment"),
                (data, plist, [], "inventory"),
                (mac_fixture(loader="/tmp/dyld"), plist, [SYSTEM_LIB], "dynamic loader"),
                (mac_fixture(extra=struct.pack("<II", 0x8000001c, 8)), plist, [SYSTEM_LIB], "override"),
                (mac_fixture(flags=0), plist, [SYSTEM_LIB], "CS_ADHOC"),
                (data, {**plist, "CFBundleIdentifier": "other"}, [SYSTEM_LIB], "identifier"),
                (data[:-1], plist, [SYSTEM_LIB], "signature bounds"),
                (data[:20] + bytes(4) + data[24:], plist, [SYSTEM_LIB], "command table"),
        ]:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                verify.macho(binary, info, imports)
        for path in ("@rpath/local.dylib", "/usr/lib/../../local.dylib", "/opt/homebrew/lib/test"):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "non-system"):
                verify.macho(mac_fixture(library=path), plist, [path])

    def test_mac_zip_and_mounted_payload_match(self):
        with tempfile.TemporaryDirectory() as root:
            app = Path(root) / "Oblique.app"
            app.mkdir()
            file = app / "Info.plist"
            file.write_bytes(b"original")
            stream = io.BytesIO()
            with ZipFile(stream, "w") as archive:
                archive.write(app, app.name)
                archive.write(file, f"{app.name}/{file.name}")
            macos.verify_image(stream, app)
            file.write_bytes(b"modified")
            with self.assertRaisesRegex(RuntimeError, "payloads differ"):
                macos.verify_image(stream, app)
            file.write_bytes(b"original")
            (app / "extra").mkdir()
            with self.assertRaisesRegex(RuntimeError, "layouts differ"):
                macos.verify_image(stream, app)
            changed = io.BytesIO()
            with ZipFile(changed, "w") as archive:
                entry = ZipInfo.from_file(app, app.name)
                entry.external_attr ^= 0o100 << 16
                archive.writestr(entry, b"")
            with self.assertRaisesRegex(RuntimeError, "modes differ"):
                macos.verify_image(changed, app)

    def test_source_tar_matches_on_both_checkout_styles(self):
        commit = verify.git("rev-parse", "HEAD").decode().strip()
        args = ("-c", "tar.umask=0002", "archive", "--format=tar", f"--prefix=Oblique-{commit}/", commit)
        lf = verify.git("-c", "core.autocrlf=false", *args)
        self.assertEqual(lf, verify.git("-c", "core.autocrlf=true", *args))
        docs = verify.source_archive(gzip.compress(lf, 1), commit, False)
        self.assertEqual(docs["Cargo.lock"], verify.git("show", commit + ":Cargo.lock"))
        with self.assertRaisesRegex(ValueError, "Source content mismatch"):
            verify.source_archive(gzip.compress(lf + b"x", 1), commit, False)

    def setUp(self):
        self.build = {"target": EXAMPLE.target, "source_commit": COMMIT,
                      "source": f"{verify.REPO}/tree/{COMMIT}", "version": EXAMPLE.version}
        self.manifest = {**self.build, "files": [], "native": {}}
        checksum = "3" * 64
        lock = f'''[[package]]
name = "oblique"
version = "{EXAMPLE.version}"
[[package]]
name = "fixture"
version = "1"
source = "{notices.REGISTRY}"
checksum = "{checksum}"
'''
        self.source = {name: name.encode() for name in verify.DOCUMENTS}
        self.source["Cargo.lock"] = lock.encode()
        url = "https://crates.io/api/v1/crates/fixture/1/download"
        root = {"bom-ref": f"pkg:cargo/oblique@{EXAMPLE.version}", "name": "oblique",
                "version": EXAMPLE.version, "type": "application",
                "properties": [{"name": "oblique:target", "value": EXAMPLE.target},
                               {"name": "oblique:source-commit", "value": COMMIT}],
                "externalReferences": [{"type": "vcs", "url": self.build["source"]}]}
        lib = {"bom-ref": "pkg:cargo/fixture@1", "purl": "pkg:cargo/fixture@1", "name": "fixture",
               "version": "1", "licenses": [{"expression": "MIT"}],
               "externalReferences": [{"type": "distribution", "url": url,
                                       "hashes": [{"alg": "SHA-256", "content": checksum}]}]}
        header = f"=== fixture 1 | MIT ===\n{url}\nSHA-256 {checksum}\n"
        self.texts = (header + "\n--- fixture/LICENSE ---\nTest notice\n"
                      "\n--- fixture/NOTICES.md ---\nSecond notice\n").encode()
        self.sbom = json.dumps({
            "bomFormat": "CycloneDX", "specVersion": "1.6",
            "metadata": {"component": root, "properties": [
                {"name": "oblique:dependency-notices-sha256", "value": verify.digest(self.texts)}]},
            "components": [lib], "dependencies": [
                {"ref": root["bom-ref"], "dependsOn": [lib["bom-ref"]]},
                {"ref": lib["bom-ref"], "dependsOn": []}]}).encode()
        self.payload = {Path(name).name: self.source[name] for name in verify.DOCUMENTS}
        self.payload.update({"BUILD.json": json.dumps(self.build).encode(), "oblique.exe": b"fixture",
                             "SBOM.cdx.json": self.sbom, "DEPENDENCY_NOTICES.txt": self.texts})

    def check_payload(self, changes):
        stream = io.BytesIO()
        with ZipFile(stream, "w") as archive:
            for name, body in (self.payload | changes).items():
                archive.writestr("Oblique/" + name, body)
        with ZipFile(stream) as archive:
            verify.structure(archive)
            root = verify.package_layout(archive, False)
            verify.check_documents(archive, root, self.manifest, self.source,
                                   changes.get("SBOM.cdx.json", self.sbom))

    def test_rejects_unexpected_entries_or_incomplete_provenance(self):
        self.check_payload({})
        for name, body, error in [
            ("extra.txt", b"unexpected", "package layout"),
            ("BUILD.json", b"{}", "provenance"),
            ("LICENSE", b"different", "document mismatch"),
            ("DEPENDENCY_NOTICES.txt", b"placeholder", "notice inventory"),
            ("DEPENDENCY_NOTICES.txt", self.texts.replace(b"Test notice", b"  "), "Empty crate"),
            ("DEPENDENCY_NOTICES.txt", self.texts.split(b"--- fixture/NOTICES")[0], "notice digest"),
            ("DEPENDENCY_NOTICES.txt", self.texts[:-6], "notice digest"),
            ("SBOM.cdx.json", self.sbom.replace(b"3" * 64, b"4" * 64), "Registry source"),
        ]:
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, error):
                self.check_payload({name: body})

    def test_rejects_link_entry(self):
        stream = io.BytesIO()
        link = ZipInfo("Oblique/README.md")
        link.external_attr = 0o120777 << 16
        with ZipFile(stream, "w") as archive:
            archive.writestr(link, b"other")
        with ZipFile(stream) as archive, self.assertRaisesRegex(ValueError, "link"):
            verify.structure(archive)

    def test_mac_bundle_identity_and_resource_map(self):
        build = Build(EXAMPLE.version, "macos-arm64", COMMIT, EXAMPLE.epoch)
        plist = macos.info(build)
        manifest = {"version": build.version, "source_commit": COMMIT, "app_id": APP_ID,
                    "native": {"bundle_version": plist["CFBundleVersion"]}}
        name = "Resources/Notices/LEGAL"
        resources = {"files2": {name: {"hash2": verify.sha256(b"fixture").digest()}}}
        for text, error in [(b"fixture", None), (b"modified", "resource mismatch")]:
            stream = io.BytesIO()
            with ZipFile(stream, "w") as archive:
                archive.writestr(verify.MAC + name, text)
                archive.writestr(verify.MAC + "Info.plist", plistlib.dumps(plist))
                archive.writestr(verify.MAC + "_CodeSignature/CodeResources", plistlib.dumps(resources))
            with ZipFile(stream) as archive:
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        verify.check_mac_bundle(archive, manifest)
                else:
                    verify.check_mac_bundle(archive, manifest)
                    with self.assertRaisesRegex(ValueError, "bundle identity"):
                        verify.check_mac_bundle(archive, {**manifest, "source_commit": "0" * 40})


class PackageRules(unittest.TestCase):
    def test_reject_unsafe_names_and_release_versions(self):
        for version in ("0.1.0", "0.1.0-alpha.1/../secret", "0.1.0-alpha.256", "0.1.65-rc.1"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                Build(version, "windows-x64", COMMIT, EXAMPLE.epoch)
        with self.assertRaises(ValueError):
            Build(EXAMPLE.version, "unsupported", COMMIT, 0)
        with self.assertRaises(ValueError):
            Build(EXAMPLE.version, "windows-x64", "main", 0)
        self.assertIn(COMMIT[:12], EXAMPLE.prefix)
        self.assertTrue(EXAMPLE.prefix.endswith("dev-unsigned"))

    def test_msi_versions_sort_by_stage_and_revision(self):
        releases = ("0.1.0-alpha.1", "0.1.0-alpha.255", "0.1.0-beta.1", "0.1.0-rc.255",
                    "0.1.1-alpha.1", "0.2.0-beta.1", "1.0.0-alpha.1")
        versions = [Build(v, "windows-x64", COMMIT, 0).msi_version for v in releases]
        numbers = [tuple(map(int, v.split("."))) for v in versions]
        self.assertEqual(sorted(set(numbers)), numbers)

    def test_windows_installer_is_scoped(self):
        xml = (ROOT / "packaging/oblique.wxs").read_text(encoding="utf-8")
        tree = ElementTree.fromstring(xml)
        for element in tree.iter():
            element.tag = element.tag.split("}")[-1]
        self.assertEqual(tree.find(".//Package").get("InstallScope"), "perUser")
        self.assertEqual(tree.find(".//Package").get("InstallPrivileges"), "limited")
        app = tree.find(".//Directory[@Id='LocalAppDataFolder']/Directory")
        self.assertEqual(app.get("Name"), "Oblique")
        self.assertEqual(tree.find(".//ShortcutProperty").get("Value"), APP_ID)
        self.assertEqual(tree.find(".//Shortcut").get("Directory"), "ProgramMenuFolder")
        self.assertEqual(tree.find(".//RegistryValue").get("Root"), "HKCU")
        self.assertTrue(all(tag not in xml for tag in ("CustomAction", "RemoveFile", "MawGram.exe",
                                                       "URL Protocol", "tdata", "HKLM")))
        self.assertIn(APP_ID, (ROOT / "crates/windows-shell/src/lib.rs").read_text(encoding="utf-8"))
        files = {e.get("Source") for e in tree.findall(".//File")}
        self.assertIn("payload/oblique.exe", files)
        for name in ("LICENSE", "LEGAL", "THIRD_PARTY_NOTICES.md", "DEPENDENCY_NOTICES.txt",
                     "AUTHORS.md", "LICENSE.MawGram", "BUILD.json", "SBOM.cdx.json"):
            self.assertIn(f"payload/{name}", files)
        self.assertIn(r"\{x\}", windows.license_rtf("{x}"))

    def test_macos_identity(self):
        for platform in ("macos-arm64",):
            build = Build(EXAMPLE.version, platform, COMMIT, EXAMPLE.epoch)
            info = macos.info(build)
            self.assertEqual(info["CFBundleIdentifier"], APP_ID)
            self.assertEqual(info["CFBundleExecutable"], "oblique")
            self.assertEqual(info["ObliqueSourceCommit"], COMMIT)
            self.assertNotIn("CFBundleURLTypes", info)

    def test_executable_architecture(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "binary"
            path.write_bytes(b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\0")
            mac = Build(EXAMPLE.version, "macos-arm64", COMMIT, 0)
            with self.assertRaises(RuntimeError):
                check_architecture(path, mac)
            path.write_bytes(bytes.fromhex("cffaedfe07000001") + bytes(56))
            with self.assertRaises(RuntimeError):
                check_architecture(path, mac)
            path.write_bytes(bytes.fromhex("cffaedfe0c000001") + bytes(56))
            check_architecture(path, mac)
            win = Build(EXAMPLE.version, "windows-x64", COMMIT, 0)
            with self.assertRaises(RuntimeError):
                check_architecture(path, win)
            header = b"MZ" + bytes(58) + struct.pack("<I", 64) + b"PE\0\0"
            path.write_bytes(header + b"\x64\x86")
            check_architecture(path, win)
            for bad in (b"", header + b"\xaa\x64", header + b"\x4c\x01"):
                path.write_bytes(bad)
                with self.assertRaises(RuntimeError):
                    check_architecture(path, win)

    def test_icons(self):
        self.assertEqual(pixel(0, 0)[3], 0)
        self.assertEqual(pixel(64, 64), (255, 246, 249, 255))
        data = ico()
        self.assertEqual(struct.unpack_from("<HHH", data), (0, 1, 7))
        for i in range(7):
            w, h, _, _, _, depth, size, offset = struct.unpack_from("<BBBBHHII", data, 6 + 16 * i)
            self.assertEqual(depth, 32)
            self.assertEqual(data[offset:offset+size], png(w or 256))
            self.assertEqual(struct.unpack_from(">II", data, offset + 16), (w or 256, h or 256))

    def test_shipping_targets(self):
        self.assertEqual(set(TARGETS), {"windows-x64", "macos-arm64"})
        for platform in ("linux-x64", "macos-intel"):
            with self.assertRaises(ValueError):
                Build(EXAMPLE.version, platform, COMMIT, 0)
            self.assertNotIn(platform, (ROOT / ".github/workflows/native.yml").read_text())

    def test_checksums(self):
        with tempfile.TemporaryDirectory() as root:
            out = Path(root)
            archive = out / "fixture.msi"
            archive.write_bytes(b"offline fixture")
            checksums(out)
            self.assertEqual((out / "SHA256SUMS.txt").read_text(),
                             f"{digest(archive)}  {archive.name}\n")

    def test_crate_notice_checksum_and_selection(self):
        with tempfile.TemporaryDirectory() as root:
            folder = Path(root)
            archive = folder / "cache/fixture/test-1.0.0.crate"
            archive.parent.mkdir(parents=True)
            selected = ("LICENSE", "fonts/OFL.txt", "LiCeNcEs.md", "UnLiCeNcE", "AUTHORS")
            with tarfile.open(archive, "w:gz") as tar:
                for name in (*selected, "private.txt"):
                    record = tarfile.TarInfo("test-1.0.0/" + name)
                    record.size = len(name)
                    tar.addfile(record, io.BytesIO(name.encode()))
            package = {"name": "test", "version": "1.0.0", "license": "MIT/Apache-2.0",
                       "manifest_path": folder / "src/fixture/test-1.0.0/Cargo.toml",
                       "source": notices.REGISTRY}
            key = ("test", "1.0.0")
            data = io.BytesIO()
            with self.assertRaises(RuntimeError):
                notices.component(package, EXAMPLE, {key: "0" * 64}, data)
            self.assertEqual(data.getvalue(), b"")
            item = notices.component(package, EXAMPLE, {key: digest(archive)}, data)
            self.assertEqual(item["licenses"], [{"expression": "MIT OR Apache-2.0"}])
            self.assertNotIn("oblique:notice-review", [p["name"] for p in item.get("properties", [])])
            for path in selected:
                self.assertIn(f"\n--- test-1.0.0/{path} ---\n{path}\n".encode(), data.getvalue())
            self.assertNotIn(b"private.txt", data.getvalue())

    def test_crate_attributions_preserve_bytes_and_require_license_review(self):
        for name, version, path in [
                ("cfg_aliases", "0.2.2", "NOTICES.md"),
                ("linebender_resource_handle", "0.1.1", "AUTHORS"),
                ("winit", "0.30.13", "docs/res/ATTRIBUTION.md"),
                ("fixture", "1", "docs/CrEdItS-third-party.txt"),
                ("fixture", "1", "cOnTrIbUtOrS_list"),
                ("fixture", "1", "CoPyRiGhTs"),
                ("fixture", "1", "fonts/AUTHORS.txt"),
                ("fixture", "1", "THIRD_PARTY"),
                ("fixture", "1", "THIRD-PARTY.md"),
                ("fixture", "1", "AtTrIbUtIoNs.txt")]:
            with self.subTest(path=path), tempfile.TemporaryDirectory() as root:
                base = f"{name}-{version}"
                archive = Path(root) / f"cache/fixture/{base}.crate"
                archive.parent.mkdir(parents=True)
                text = b"\xc2\xa9 fixture\r\n  trailing spaces  "
                with tarfile.open(archive, "w:gz") as tar:
                    for filename in (path, "authorship.txt", "creditscore.md", "docs/NOTICES/readme.txt"):
                        record = tarfile.TarInfo(f"{base}/{filename}")
                        record.size = len(text)
                        tar.addfile(record, io.BytesIO(text))
                self.assertEqual(list(notices.license_files(archive)), [(f"{base}/{path}", text)])
                package = {"name": name, "version": version, "license": "MIT",
                           "manifest_path": Path(root) / f"src/fixture/{base}/Cargo.toml",
                           "source": notices.REGISTRY}
                data = io.BytesIO()
                item = notices.component(package, EXAMPLE, {(name, version): digest(archive)}, data)
                self.assertIn(f"\n--- {base}/{path} ---\n".encode() + text + b"\n", data.getvalue())
                review = "No bundled license text. Review before publication."
                self.assertIn({"name": "oblique:notice-review", "value": review},
                              item.get("properties", []))
                self.assertIn(review.encode(), data.getvalue())

    def test_embedded_attribution_is_exact_bounded_and_required(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "source.crate"
            header = b"Copyright example\r\nRedistribution terms\n"
            body = b"Table\n" + header + b"x" * 1_100_000
            name = "test-1/data/list.txt"
            with tarfile.open(path, "w:gz") as tar:
                record = tarfile.TarInfo(name)
                record.size = len(body)
                tar.addfile(record, io.BytesIO(body))
            excerpt = (2, 3, verify.digest(header))
            self.assertEqual(list(notices.license_files(path, excerpts={name: excerpt})),
                             [(name, header)])
            with self.assertRaisesRegex(RuntimeError, "notice changed"):
                list(notices.license_files(path, excerpts={name: (1, 3, excerpt[2])}))
            with self.assertRaisesRegex(RuntimeError, "Missing embedded"):
                list(notices.license_files(path, excerpts={"other": excerpt}))

    def test_supplemental_licenses_require_matching_crate_revision(self):
        for key, group in notices.SUPPLEMENTS.items():
            self.assertRegex(key, r"^[a-zA-Z0-9_-]+@[^/]+$")
            self.assertRegex(group["commit"], r"^[a-f0-9]{40}$")
            for name, url in group["texts"].items():
                self.assertTrue(url.startswith("https://"))
                if name == "ANGLE-LICENSE.txt":
                    self.assertEqual(key, "khronos_api@3.1.0")
                    self.assertEqual(group["commit"], "f150967b1c44ae888e6676f93f639ebc82771bdc")
                    self.assertEqual(url, "https://github.com/google/angle/blob/"
                                     "7403dd2cd3764fe96660fe09892e764e9ae1dbca/LICENSE")
                elif name != "SPDX-MIT-template.txt":
                    self.assertIn(group["commit"], url)
        with tempfile.TemporaryDirectory() as root:
            archive = Path(root) / "source.crate"
            with tarfile.open(archive, "w:gz") as tar:
                record = tarfile.TarInfo("source-1.0/.cargo_vcs_info.json")
                text = ('{"git":{"sha1":"' + COMMIT + '"}}').encode()
                record.size = len(text)
                tar.addfile(record, io.BytesIO(text))
            self.assertEqual(list(notices.license_files(archive, COMMIT)), [])
            with self.assertRaises(RuntimeError):
                list(notices.license_files(archive, "0" * 40))

    def test_angle_source_and_license_are_pinned_separately_from_xml_headers(self):
        group = notices.SUPPLEMENTS["khronos_api@3.1.0"]
        self.assertIn("ANGLE-LICENSE.txt", group["texts"])
        self.assertEqual(digest(notices.LICENSES / "ANGLE-LICENSE.txt"),
                         "bf4da21bd20bcfb5b60b7ecc67fa864a79be049e21d6178076887f178dd6c71a")
        inputs = group["inputs"]
        self.assertEqual(set(inputs), {f"khronos_api-3.1.0/api_angle/scripts/{api}_angle_ext.xml"
                                       for api in ("egl", "gl")})
        with tempfile.TemporaryDirectory() as root:
            archive = Path(root) / "source.crate"
            header = (b"    Copyright 2018 The ANGLE Project Authors. All rights reserved.\n"
                      b"    Use of this source code is governed by a BSD-style license that can be\n"
                      b"    found in the LICENSE file.\n")
            body = b"\n\n\n" + header + b"changed outside the header"
            name = next(iter(inputs))
            excerpts = {name: notices.EXCERPTS["khronos_api"][name]}
            with tarfile.open(archive, "w:gz") as tar:
                record = tarfile.TarInfo(name)
                record.size = len(body)
                tar.addfile(record, io.BytesIO(body))
            self.assertEqual(list(notices.license_files(archive, excerpts=excerpts)), [(name, header)])
            checked = notices.license_files(archive, excerpts=excerpts, inputs={name: verify.digest(body)})
            self.assertEqual(list(checked), [(name, header)])
            with self.assertRaisesRegex(RuntimeError, "Notice input changed"):
                list(notices.license_files(archive, excerpts=excerpts, inputs=inputs))
            with self.assertRaisesRegex(RuntimeError, "Missing supplemental"):
                list(notices.license_files(archive, inputs={"absent": inputs[name]}))

    def test_apple_notice_evidence_and_review_flags(self):
        manifest = notices.LICENSES / "dispatch-Cargo.toml.orig"
        package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        self.assertEqual((package["name"], package["version"], package["authors"], package["license"]),
                         ("dispatch", "0.2.0", ["Steven Sheldon"], "MIT"))
        template = (notices.LICENSES / "SPDX-MIT-template.txt").read_bytes()
        for name, version, filename, review in [
                ("dispatch", "0.2.0", manifest.name, True),
                ("objc2-foundation", "0.3.2", "objc2-LICENSE.md", True),
                ("objc2-foundation", "0.2.2", "objc2-LICENSE.txt", False)]:
            with self.subTest(version=version, name=name), tempfile.TemporaryDirectory() as root:
                group = notices.SUPPLEMENTS[f"{name}@{version}"]
                evidence = (notices.LICENSES / filename).read_bytes()
                base = f"{name}-{version}"
                archive = Path(root) / f"cache/fixture/{base}.crate"
                archive.parent.mkdir(parents=True)
                files = {".cargo_vcs_info.json": json.dumps({"git": {"sha1": group["commit"]}}).encode()}
                if name == "dispatch":
                    files["Cargo.toml.orig"] = evidence
                    self.assertEqual(group["inputs"], {f"{base}/Cargo.toml.orig": digest(manifest)})
                if name == "objc2-foundation":
                    files.update({"src/copying.rs": b"code", "src/tests/copying.rs": b"test",
                                  "COPYING": b"Keep this notice"})
                with tarfile.open(archive, "w:gz") as tar:
                    for path, contents in files.items():
                        record = tarfile.TarInfo(f"{base}/{path}")
                        record.size = len(contents)
                        tar.addfile(record, io.BytesIO(contents))
                package = {"name": name, "version": version, "license": "MIT",
                           "manifest_path": Path(root) / f"src/fixture/{base}/Cargo.toml",
                           "source": notices.REGISTRY}
                data = io.BytesIO()
                item = notices.component(package, EXAMPLE, {(name, version): digest(archive)}, data)
                body = data.getvalue()
                self.assertIn(evidence, body)
                if name == "dispatch":
                    self.assertEqual(body.count(evidence), 1)
                if name == "objc2-foundation":
                    self.assertEqual(list(notices.license_files(archive)),
                                     [(f"{base}/COPYING", files["COPYING"])])
                    self.assertNotIn(b"copying.rs", body)
                    self.assertIn(f"\n--- {base}/COPYING ---\nKeep this notice\n".encode(), body)
                if review:
                    self.assertLess(body.index(evidence), body.index(template))
                    self.assertIn("reference template", group["review"])
                    self.assertIn(group["review"].encode(), body)
                    self.assertEqual(item["properties"], [
                        {"name": "oblique:notice-review", "value": group["review"]}])
                else:
                    self.assertNotIn(template, body)

    def test_workflow_boundaries(self):
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            text = path.read_text(encoding="utf-8")
            self.assertNotRegex(text, r"pull_request_target|contents: write|secrets\.|gh release")
            self.assertIn("persist-credentials: false", text)
            for action in re.findall(r"uses: (\S+)", text):
                self.assertRegex(action, r"^actions/[a-z-]+@[0-9a-f]{40}$")


if __name__ == "__main__":
    unittest.main()
