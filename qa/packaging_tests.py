"""Offline platform-independent packaging invariants. No installer is executed."""
import io
from pathlib import Path
import re
import struct
import sys
import tarfile
import tempfile
import unittest
from xml.etree import ElementTree

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from build import check_architecture, checksums
from common import ROOT, digest
from identity import APP_ID, TARGETS, Build, ico, pixel, png
import macos
import notices
import windows

COMMIT = "18" * 20
EXAMPLE = Build("0.1.0-alpha.1", "windows-x64", COMMIT, 1790000000)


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
            with tarfile.open(archive, "w:gz") as tar:
                for name in ("LICENSE", "fonts/OFL.txt", "private.txt"):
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
            self.assertIn(b"fonts/OFL.txt", data.getvalue())
            self.assertNotIn(b"private.txt", data.getvalue())

    def test_supplemental_licenses_require_matching_crate_revision(self):
        for key, group in notices.SUPPLEMENTS.items():
            self.assertRegex(key, r"^[a-zA-Z0-9_-]+@[^/]+$")
            self.assertRegex(group["commit"], r"^[a-f0-9]{40}$")
            for name, url in group["texts"].items():
                self.assertTrue(url.startswith("https://"))
                if name != "SPDX-MIT-template.txt":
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

    def test_workflow_boundaries(self):
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            text = path.read_text(encoding="utf-8")
            self.assertNotRegex(text, r"pull_request_target|contents: write|secrets\.|gh release")
            self.assertIn("persist-credentials: false", text)
            for action in re.findall(r"uses: (\S+)", text):
                self.assertRegex(action, r"^actions/[a-z-]+@[0-9a-f]{40}$")


if __name__ == "__main__":
    unittest.main()
