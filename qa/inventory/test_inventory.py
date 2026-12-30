"""Consistency checks that also run offline without the legacy repository."""

import collections
import csv
import unittest

from generate import serialize
from settings import (BLOCKED, EXCEPTION, IN_PROGRESS, NOT_STARTED, MIG_COLUMNS, PARITY_COLUMNS,
                      MARKERS, EXTRA, EXCLUDED, SECRETS, parse_default, policy, rules)
from source import ROOT


def read(path):
    with (ROOT / path).open(encoding="utf-8", newline="") as file:
        return list(csv.DictReader(file, delimiter="\t"))


class InventoryTests(unittest.TestCase):
    def test_schemas_and_scope(self):
        scope = {r["ID"] for r in read("SCOPE.tsv")}
        for path, header in [("MIGRATION_MATRIX.tsv", MIG_COLUMNS), ("PARITY_MATRIX.tsv", PARITY_COLUMNS)]:
            rows = read(path)
            self.assertEqual(list(rows[0]), header)
            self.assertEqual(len(rows), len(set(row["id"] for row in rows)))
            self.assertFalse({row["requirement"] for row in rows} - scope)
            self.assertFalse({row["status"] for row in rows} - {NOT_STARTED, IN_PROGRESS, BLOCKED, EXCEPTION})
            self.assertEqual(serialize(header, [list(r.values()) for r in rows]), (ROOT / path).read_bytes())

    def test_safe_settings(self):
        rows = {r["legacy_key"]: r for r in read("MIGRATION_MATRIX.tsv") if r["id"].startswith("CFG.")}
        self.assertEqual(len(rows), 351 + len(MARKERS) + len(EXTRA) + 1)
        self.assertEqual(sum(r["preset_domain"] != "-" for r in rows.values()), 154)
        self.assertEqual(sum(r["treatment"] == "map" for r in rows.values()), 222)
        reviewed = rules(ROOT / "crates/migration/src/rules.rs")
        self.assertEqual({key for key, row in rows.items() if row["treatment"] == "map"}, set(reviewed))
        for key, row in rows.items():
            expected = policy(key, key in reviewed, row["visibility"])
            self.assertEqual((row["treatment"], row["reason"], row["status"]), expected, key)
        for key in EXCLUDED | SECRETS | MARKERS:
            self.assertEqual(rows[key]["new_key"], "-", key)
        for key in EXTRA:
            self.assertIn("implicit Qt", rows[key]["source"])
        self.assertEqual(rows["ayu_ghost_read"]["alias_or_override"], "ghost_read")
        self.assertEqual(rows["translate_button"]["alias_or_override"], "Core.translateButtonEnabled")
        self.assertEqual(rows["maw_avatar_shape"]["preset_domain"], "0..6")
        self.assertEqual(rows["maw_avatar_shape"]["new_domain"], "0..8")
        self.assertEqual(rows["external_supporter_badges"]["old_default"], "false")

    def test_no_source_promotion(self):
        rows = read("PARITY_MATRIX.tsv")
        self.assertTrue(all(r["public"] == r["native"] == r["ci"] == "-" for r in rows))
        self.assertEqual(sum(r["id"].startswith("MOD.") for r in rows), 58)
        self.assertEqual(sum(r["id"].startswith("PAGE.") for r in rows), 14)
        self.assertEqual(next(r for r in rows if r["id"] == "CFG.maw_radial_menu")["status"], EXCEPTION)
        tl = read("docs/legacy/tl.tsv")
        self.assertEqual(collections.Counter((r["schema"], r["kind"]) for r in tl), {
            ("api", "constructor"): 1739, ("api", "method"): 867,
            ("mtproto", "constructor"): 59, ("mtproto", "method"): 10})
        for r in rows:
            if r["id"].startswith("RPC."):
                self.assertEqual(r["source_visibility"], "lexical native reference")

    def test_rpc_evidence_for_named_consumers(self):
        # Only compare explicitly mapped consumers with existing legacy references.
        # A generated binding alone does not establish implementation or acceptance.
        rows = {r["id"]: r for r in read("PARITY_MATRIX.tsv")}
        for rpc in read("crates/telegram/TL.tsv"):
            key = "RPC.api." + rpc["symbol"]
            if rpc["kind"] != "rpc" or rpc["consumer"] == "binding only" or key not in rows:
                continue
            with self.subTest(rpc=key):
                self.assertIn("crates/telegram/src/" + rpc["consumer"] + " — ", rows[key]["stand"])
                self.assertIn(rows[key]["status"], (IN_PROGRESS, BLOCKED))

    def test_reject_drift(self):
        with self.assertRaises(ValueError):
            parse_default('u"arbitrary unreviewed string"_q')
        with self.assertRaises(ValueError):
            serialize(["id"], [["one"], ["one"]])
        with self.assertRaises(ValueError):
            serialize(["id"], [["embedded\nnewline"]])


if __name__ == "__main__":
    unittest.main()
