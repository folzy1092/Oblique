"""Synthetic-only tests for the acceptance record validator."""
import json
import unittest

from native_acceptance import Invalid, unique_object, validate

SHA, LOCK, ART = "a" * 40, "b" * 64, "c" * 64


def row(cid="cargo-test-all", result="pass", passed=3, failed=0, ignored=1,
        flags=None):
    if flags is None:
        flags = ["--workspace", "--locked", "--all-features"]
    return dict(id=cid, result=result, passed=passed, failed=failed, ignored=ignored, flags=flags)


def plain(cid, result="pass", flags=None):
    return row(cid, result, None, None, None, [] if flags is None else flags)


def record(*checks):
    return dict(schema_version=1, source_sha=SHA, lock_sha256=LOCK,
                target="windows-x64", host_os="windows", host_arch="x86_64",
                tier="hosted-ci", build_profile="debug", artifact_sha256=None,
                ci_run_id=51915543425, ci_attempt=1, live_authorized=False,
                checks=list(checks or [row()]))


class AcceptanceTests(unittest.TestCase):
    def checked(self, r, artifact=None):
        return validate(r, source_sha=SHA, lock_sha256=LOCK, artifact_sha256=artifact)

    def test_partial_report_not_a_global_pass(self):
        r = record(row(), plain("launch", "blocked"),
                   row("cargo-test-default", "not-run", 0, 0, 0, []),
                   plain("fmt", "fail"))
        self.assertEqual(self.checked(r), {"pass": 1, "blocked": 1, "not-run": 1, "fail": 1})

    def test_stale_commit_or_lock(self):
        for key in ["source_sha", "lock_sha256"]:
            r = record()
            r[key] = "d" * len(r[key])
            with self.assertRaises(Invalid):
                self.checked(r)

    def test_wrong_native_arch_and_synthetic_tier(self):
        r = record()
        r["target"] = "macos-arm64"
        with self.assertRaises(Invalid):
            self.checked(r)
        r.update(tier="synthetic", host_os="linux", ci_run_id=None, ci_attempt=None)
        self.assertEqual(self.checked(r)["pass"], 1)

    def test_zero_tests_or_failed_tests_cannot_pass(self):
        for passed, failed in [(0, 0), (3, 1)]:
            with self.assertRaises(Invalid):
                self.checked(record(row(passed=passed, failed=failed)))
        r = record(row(result="fail", passed=0, failed=0, ignored=0))
        self.assertEqual(self.checked(r)["fail"], 1)  # compiler failed before any test

    def test_required_flags_and_order(self):
        with self.assertRaises(Invalid):
            self.checked(record(row(flags=["--workspace", "--locked"])))
        flags = ["--workspace", "--all-targets", "--all-features", "--locked", "--", "-D", "warnings"]
        self.assertEqual(self.checked(record(plain("cargo-clippy-all", flags=flags)))["pass"], 1)
        with self.assertRaises(Invalid):
            self.checked(record(plain("cargo-clippy-all", flags=list(reversed(flags)))))

    def test_release_flag_must_match_profile(self):
        r = record()
        r["build_profile"] = "release"
        with self.assertRaises(Invalid):
            self.checked(r)
        r["checks"][0]["flags"].append("--release")
        self.assertEqual(self.checked(r)["pass"], 1)

    def test_package_proof_and_gatekeeper_block(self):
        r = record(plain("artifact"), plain("install-upgrade-uninstall", "blocked"))
        r.update(build_profile="release", artifact_sha256=ART)
        with self.assertRaises(Invalid):
            self.checked(r)
        self.assertEqual(self.checked(r, ART)["blocked"], 1)
        r["tier"] = "synthetic"
        r.update(ci_run_id=None, ci_attempt=None)
        with self.assertRaises(Invalid):
            self.checked(r, ART)

    def test_live_requires_separate_tier_consent(self):
        r = record(plain("live-login"))
        with self.assertRaises(Invalid):
            self.checked(r)
        r.update(tier="live-test", ci_run_id=None, ci_attempt=None)
        with self.assertRaises(Invalid):
            self.checked(r)
        r["live_authorized"] = True
        self.assertEqual(self.checked(r)["pass"], 1)

    def test_ci_run_and_physical_evidence_are_distinct(self):
        r = record(plain("perf-pairs"))
        with self.assertRaises(Invalid):
            self.checked(r)
        r.update(tier="physical", ci_run_id=None, ci_attempt=None)
        self.assertEqual(self.checked(r)["pass"], 1)
        r.update(ci_run_id=1)
        with self.assertRaises(Invalid):
            self.checked(r)

    def test_duplicate_checks_and_unexpected_fields(self):
        r = record(row(), row())
        with self.assertRaises(Invalid):
            self.checked(r)
        r = record()
        r["checks"][0]["extra"] = "private content not allowed"
        with self.assertRaisesRegex(Invalid, "^check fields$"):
            self.checked(r)

    def test_duplicate_json_key(self):
        with self.assertRaisesRegex(Invalid, "^duplicate JSON key$"):
            json.loads('{"tier":"physical","tier":"hosted-ci"}', object_pairs_hook=unique_object)

    def test_unknown_state_and_bools_invalid(self):
        r = record()
        r["checks"][0]["result"] = "unknown"
        with self.assertRaises(Invalid):
            self.checked(r)
        r = record()
        r["checks"][0]["passed"] = True
        with self.assertRaises(Invalid):
            self.checked(r)


if __name__ == "__main__":
    unittest.main()
