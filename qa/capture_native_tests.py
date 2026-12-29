# SPDX-License-Identifier: GPL-3.0-or-later
"""Offline checks for native capture isolation. No executable or personal data needed."""

import os
import unittest
from unittest.mock import patch

from capture_native import child_environment, windows_temp


class CaptureIsolation(unittest.TestCase):
    def test_only_fixed_software_renderer_for_disposable_windows_capture(self):
        with patch.dict(os.environ, {"GALLIUM_DRIVER": "llvmpipe"}, clear=True):
            self.assertEqual(child_environment("sandbox", "root")["GALLIUM_DRIVER"], "llvmpipe")
            self.assertNotIn("GALLIUM_DRIVER", child_environment("sandbox"))
        with patch.dict(os.environ, {"GALLIUM_DRIVER": "unknown"}, clear=True):
            self.assertNotIn("GALLIUM_DRIVER", child_environment("sandbox", "root"))

    def test_windows_prefers_the_unexpanded_native_tmp(self):
        native = r"C:\Users\SYNTH~1\AppData\Local\Temp"
        ambient = {"TMP": native, "TEMP": r"D:\Other", "TMPDIR": r"E:\Other",
                   "HOME": "outside", "GITHUB_TOKEN": "synthetic", "PATH": "test-path"}
        self.assertEqual(windows_temp(ambient), native)
        self.assertEqual(windows_temp({"TEMP": native}), native)
        with patch.dict(os.environ, ambient, clear=True):
            child = child_environment("isolated", windows_temp(ambient))
        self.assertNotIn("GITHUB_TOKEN", child)
        self.assertEqual(child["PATH"], "test-path")
        for key in ("TMP", "TEMP", "TMPDIR"):
            self.assertEqual(child[key], native)
        for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"):
            self.assertEqual(child[key], "isolated")

    def test_windows_requires_an_absolute_drive_path(self):
        for root in ("", ".", r"C:tmp", r"C:\..\tmp", r"\\host\share", r"\\?\C:\tmp"):
            with self.assertRaises(ValueError):
                windows_temp({"TMP": root})

    def test_unix_temp_stays_in_the_sandbox(self):
        with patch.dict(os.environ, {"TMPDIR": "outside", "TMP": "outside"}, clear=True):
            child = child_environment("isolated")
        for key in ("TMP", "TEMP", "TMPDIR", "HOME"):
            self.assertEqual(child[key], "isolated")


if __name__ == "__main__":
    unittest.main()
