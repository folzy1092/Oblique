# Native acceptance records (OB-NATIVE-ACCEPT-01)

Use a clean checkout of the exact candidate, a separate per-worktree `CARGO_TARGET_DIR`, and a disposable OS user with a private temporary directory. Never use the original client profile, `tdata`, a personal account or a shared build-output directory. Verify `git rev-parse HEAD`, SHA-256 of `Cargo.lock` and `rustc -vV` before running checks. Compare those values with the coordinator's independently selected revision. A registry download cache may be shared; compiled workspace output must not be shared. Native targets are Windows x64 (MSVC) and Apple Silicon macOS arm64. Identify a third machine's OS and architecture before assigning it; do not infer a third supported target from availability.

## Run and record only the tier actually observed

| Tier | What it establishes |
|---|---|
| `synthetic` | Local deterministic tests or synthetic transport; no target or service acceptance |
| `hosted-ci` | Exact GitHub Actions run and attempt on matching native architecture; no physical input or live Telegram proof |
| `physical` | Matching physical OS/architecture, separately recorded; no live service proof |
| `live-test` | Separately authorized disposable Telegram account experiment on matching native OS; never a personal account |

Use existing [CI](../.github/workflows/ci.yml), [development packaging](PACKAGING.md), [first-run](FIRST_RUN.md), [benchmark rules](../BENCHMARKS.md), `qa/capture_native.py`, and `qa/launch_windows.py` / `qa/launch_apple.py` where appropriate. Do not disable OS security protections or change permissions of existing profiles. Test on a trusted isolated account; a blocked Gatekeeper or unavailable runner is not a successful check. Do not provision identity, sign, publish, or activate production updates without the owner's control. No real credentials, usernames, recipient identifiers, raw screenshots, chat data, logs, personal paths, or device identifiers belong in the record. The Boolean `live_authorized` is the worker's attestation of separate consent, not permission to connect.

## Minimal gates

- G2 (`live-login`, `live-dialog-history`, `live-send-reconnect`, `live-session-restore`, `live-account-isolation`): owner-provisioned project identity through the OS credential manager and explicitly approved disposable accounts only. Exercise QR or telephone login, 2FA and cancellation, correct recipient and exactly one test message across disconnect/ACK ambiguity and explicit retry, history paging, explicit read boundaries, restart/own-session restore, lock/logout, two separate accounts. No transfer of existing sessions from MawGram.
- G3/G4 (`visual-matrix`, `keyboard-ime`, `preset-rollback`, `profile-isolation`): four styles, light/dark, narrow/wide and DPI, real keyboard/IME/focus; cancel, import, export, restart, undo; 1/2/7/100 synthetic slots are capacity fixtures, not created Telegram accounts. Confirm source file unchanged and existing user profiles untouched.
- G5 (`perf-pairs`, `soak`): follow BENCHMARKS on same native hardware with matched original/Oblique builds, data, quality, warm/cold sets. Keep separate aggregate timing evidence with both revisions. A synthetic or hosted run may still be useful, but a physical paired performance pass cannot be inferred. No protected audio or personal messages in fixtures.
- G6 (`artifact`, `launch`, `install-upgrade-uninstall`): native build from candidate, independently verified archive hash, package format and architecture, clean disposable OS user, install/upgrade/uninstall preserve unrelated data and original client. Signing, notarization, publication and owner G7 are separate. A dev-unsigned package is not a production release.

## Five-minute aggregate record

Save a small JSON file outside Git and personal profile directories. Use one tier, exact source revision, target and build profile per file. Example below uses fake hashes and run number; replace with actual values. Set `ci_run_id` and `ci_attempt` to null outside hosted CI; `artifact_sha256` to null if no artifact was checked. For wrong/unknown native architecture do not create a matching native pass record. Record `pass`, `fail`, `blocked`, or `not-run`; missing check rows are unreported, never passed. Cargo test rows use the actual aggregate counts, with zero counts if not run. A compiler failure before running any test may be `fail` with zero counts. Other rows use null counts. Only the four Cargo test/Clippy IDs accept their exact documented flags; other rows use `flags: []`. Add `--release` before `--` for release Cargo checks. Use separate records for debug and release.

```json
{
  "schema_version": 1,
  "source_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "lock_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "target": "windows-x64",
  "host_os": "windows",
  "host_arch": "x86_64",
  "tier": "hosted-ci",
  "build_profile": "debug",
  "artifact_sha256": null,
  "ci_run_id": 123,
  "ci_attempt": 1,
  "live_authorized": false,
  "checks": [
    {"id":"cargo-test-all", "result":"pass", "passed":3, "failed":0, "ignored":1,
     "flags":["--workspace","--locked","--all-features"]},
    {"id":"launch", "result":"blocked", "passed":null, "failed":null, "ignored":null,
     "flags":[]}
  ]
}
```

Run `python qa/native_acceptance.py RECORD.json --source-sha EXPECTED_FULL_SHA --lock-sha256 EXPECTED_LOCK_SHA256`. For a record involving an archive add `--artifact-sha256 EXPECTED_TRUSTED_ARCHIVE_SHA256`; use the hash established through the trusted Actions/packaging verification, not a value copied out of the report itself. The validator reads only the supplied bounded JSON, emits counts by result, rejects unknown or duplicate fields, revision/architecture mismatches and invalid pass declarations. `valid_record: true` means structurally consistent only; `release_ready` is always `not-evaluated`. Review the actual tool output, run metadata, build hashes, and scenario evidence before updating PLAN/SCOPE/PARITY. It does not inspect binaries, execute a test, verify consent, or authenticate a worker. It never publishes or changes an acceptance status.

Run its deterministic synthetic checks: `python -B qa/native_acceptance_tests.py`.
