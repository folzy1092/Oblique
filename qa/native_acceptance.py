#!/usr/bin/env python3
"""Validate a narrow, content-free Oblique acceptance record, not its truth."""
import argparse
import json
import re
from pathlib import Path

TARGETS = {"windows-x64": ("windows", "x86_64"),
           "macos-arm64": ("macos", "aarch64")}
TIERS = {"synthetic", "hosted-ci", "physical", "live-test"}
RESULTS = {"pass", "fail", "blocked", "not-run"}
CHECKS = {
    "cargo-test-default", "cargo-test-all", "cargo-clippy-default",
    "cargo-clippy-all", "fmt", "supply-chain", "artifact",
    "launch", "install-upgrade-uninstall", "visual-matrix", "keyboard-ime",
    "preset-rollback", "profile-isolation", "perf-pairs", "soak",
    "live-login", "live-dialog-history", "live-send-reconnect",
    "live-session-restore", "live-account-isolation",
}
CARGO = {
    "cargo-test-default": {"--workspace", "--locked"},
    "cargo-test-all": {"--workspace", "--locked", "--all-features"},
    "cargo-clippy-default": {"--workspace", "--all-targets", "--locked", "--", "-D", "warnings"},
    "cargo-clippy-all": {"--workspace", "--all-targets", "--locked", "--all-features", "--", "-D", "warnings"},
}
PACKAGE = {"artifact", "install-upgrade-uninstall"}
PHYSICAL = {"keyboard-ime", "perf-pairs"}
TOP = {"schema_version", "source_sha", "lock_sha256", "target", "host_os",
       "host_arch", "tier", "build_profile", "artifact_sha256", "ci_run_id",
       "ci_attempt", "live_authorized", "checks"}
ROW = {"id", "result", "passed", "failed", "ignored", "flags"}
MAX_RECORD = 32768


class Invalid(ValueError):
    pass


def require(ok, field):
    if not ok:
        # Never echo supplied values or identifiers beyond our fixed schema.
        raise Invalid(field)


def digest(value, length):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{%d}" % length, value) is not None


def number(value, lower=0):
    return type(value) is int and lower <= value <= 1_000_000_000_000


def unique_object(items):
    result = {}
    for key, value in items:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def validate(record, *, source_sha, lock_sha256, artifact_sha256=None):
    require(digest(source_sha, 40) and digest(lock_sha256, 64), "expected revisions")
    require(type(record) is dict and set(record) == TOP, "record fields")
    r = record
    require(type(r["schema_version"]) is int and r["schema_version"] == 1, "schema_version")
    require(r["source_sha"] == source_sha and r["lock_sha256"] == lock_sha256, "revision mismatch")
    require(isinstance(r["target"], str) and r["target"] in TARGETS, "target")
    require(isinstance(r["tier"], str) and r["tier"] in TIERS, "tier")
    require(r["host_os"] in ("windows", "macos", "linux") and
            r["host_arch"] in ("x86_64", "aarch64"), "host")
    if r["tier"] != "synthetic":
        require((r["host_os"], r["host_arch"]) == TARGETS[r["target"]], "native host mismatch")
    require(r["build_profile"] in ("debug", "release"), "build_profile")
    require(type(r["live_authorized"]) is bool, "live_authorized")
    if r["tier"] == "live-test":
        require(r["live_authorized"], "live test consent not attested")
    else:
        require(not r["live_authorized"], "unexpected live consent field")
    if r["tier"] == "hosted-ci":
        require(number(r["ci_run_id"], 1) and number(r["ci_attempt"], 1), "CI run identity")
    else:
        require(r["ci_run_id"] is None and r["ci_attempt"] is None, "unexpected CI run")
    if r["artifact_sha256"] is not None or artifact_sha256 is not None:
        require(digest(artifact_sha256, 64) and r["artifact_sha256"] == artifact_sha256,
                "artifact mismatch")
    require(type(r["checks"]) is list and 0 < len(r["checks"]) <= len(CHECKS), "checks")
    seen = set()
    counts = dict.fromkeys(sorted(RESULTS), 0)
    for check in r["checks"]:
        require(type(check) is dict and set(check) == ROW, "check fields")
        cid, result = check["id"], check["result"]
        require(isinstance(cid, str) and cid in CHECKS and cid not in seen, "check id")
        seen.add(cid)
        require(isinstance(result, str) and result in RESULTS, "check result")
        counts[result] += 1
        flags = check["flags"]
        require(type(flags) is list and len(flags) <= 8 and
                all(isinstance(x, str) and len(x) <= 32 for x in flags), "cargo flags")
        required = CARGO.get(cid, set())
        permitted = required | ({"--release"} if required else set())
        require(set(flags) <= permitted and len(set(flags)) == len(flags), "cargo flags")
        passed, failed, ignored = (check[k] for k in ("passed", "failed", "ignored"))
        is_test = cid.startswith("cargo-test-")
        if is_test:
            require(all(number(n) for n in (passed, failed, ignored)), "test counts")
            if result == "pass":
                require(passed > 0 and failed == 0, "test pass without executed successes")
            elif result == "not-run":
                require(passed == failed == ignored == 0, "not-run test counts")
        else:
            require(passed is None and failed is None and ignored is None, "unexpected test counts")
        if result == "pass":
            if required:
                expected_flags = required | ({"--release"} if r["build_profile"] == "release" else set())
                require(set(flags) == expected_flags, "missing cargo flags")
                if "-D" in required:
                    require(flags[-3:] == ["--", "-D", "warnings"], "Clippy flags order")
            if cid in PACKAGE:
                require(r["tier"] != "synthetic" and r["build_profile"] == "release"
                        and artifact_sha256 is not None, "package proof missing")
            if cid in PHYSICAL:
                require(r["tier"] in ("physical", "live-test"), "physical proof missing")
            if cid.startswith("live-"):
                require(r["tier"] == "live-test" and r["live_authorized"], "live proof missing")
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("record", type=Path)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--lock-sha256", required=True)
    parser.add_argument("--artifact-sha256")
    args = parser.parse_args()
    try:
        # A caller supplies only the exported aggregate record, never logs or raw data.
        with args.record.open("rb") as f:
            raw = f.read(MAX_RECORD + 1)
        require(len(raw) <= MAX_RECORD, "record size")
        record = json.loads(raw, object_pairs_hook=unique_object)
        counts = validate(record, source_sha=args.source_sha, lock_sha256=args.lock_sha256,
                          artifact_sha256=args.artifact_sha256)
    except Invalid as exc:
        print(f"INVALID: {exc}")
        return 2
    except (OSError, ValueError, RecursionError):
        print("INVALID: unreadable or malformed record")
        return 2
    print(json.dumps({"valid_record": True, "counts": counts, "release_ready": "not-evaluated"},
                     sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
