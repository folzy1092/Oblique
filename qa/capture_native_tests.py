# SPDX-License-Identifier: GPL-3.0-or-later
"""Offline checks for native capture isolation. No executable or personal data needed."""

import os
import unittest
from unittest.mock import patch

from capture_native import WIZARD_STAGES, child_environment, verify_wizard_frame, windows_temp


class WizardTransitions(unittest.TestCase):
    @staticmethod
    def frame(index):
        slot = 7 if 6 <= index <= 10 else 1
        return dict(file=f"{index:02d}-{WIZARD_STAGES[index - 1]}.png", active=slot, slots=slot,
                    pixels=[960, 540], pixels_per_point=0.75,
                    click=None if index in (7, 13) else [125, 40],
                    text_bounds=[[[100, 30, 150, 50], [0, 0, 1280, 720]]])

    def test_all_stages_reject_wrong_roster_active_slot_and_click(self):
        self.assertEqual(len(WIZARD_STAGES), 13)
        for i in range(1, 14):
            frame = self.frame(i)
            verify_wizard_frame(frame, i)
            for changes in (dict(slots=2), dict(active=2), dict(slots=True),
                            dict(file="00-unexpected.png"),
                            dict(click=None if frame["click"] else [125, 40])):
                with self.subTest(i=i, changes=changes), self.assertRaises(ValueError):
                    verify_wizard_frame(frame | changes, i)

    def test_clipping_wrong_center_and_ambiguous_target(self):
        frame = self.frame(3)
        frame["text_bounds"][0][1][0] = 100.5
        verify_wizard_frame(frame, 3)
        for changes in (dict(click=[120, 40]), dict(click=[float("nan"), 40]),
                        dict(click=[1281, 40]), dict(text_bounds=frame["text_bounds"] * 2),
                        dict(text_bounds=[[[100, 30, 150, 50], [101, 0, 1280, 720]]])):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                verify_wizard_frame(frame | changes, 3)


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
