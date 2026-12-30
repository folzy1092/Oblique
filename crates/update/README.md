# Oblique offline update verification

SEC-09 · F-09 · REL-05 · GPL-3.0-or-later · @matveykurtov and @cocainemodel

**Disabled in development.** `Verifier::for_current_build()` returns
`Error::NoTrustedKeys` before accessing any files. The project has no approved
release key. The unsigned build manifests and checksums described in
[packaging](../../docs/PACKAGING.md) cannot authorize updates.

## Desktop contract

On a worker, call `verify(manifest, signature, installer, private_state_dir)`
with absolute paths to three user-selected local files and a dedicated,
pre-existing Oblique update directory. Use a private per-user directory
on a local filesystem, outside application files, downloads and profiles.
The application controls this directory. Never take it from update metadata.
On Unix it must be owned by the current user with mode 0700. Windows requires
an inherited private ACL. Native ACL verification remains a release gate.

Display `version()`, `source_commit()` and `bytes()`. Cancel by dropping the
preview. After explicit confirmation, `stage()` rechecks the open installer
while copying, verifies the copy and clock, then publishes a signed receipt by
rename under a file lock. The only staged payload has a fixed `.pending` name.
The receipt is saved under the fixed `.incomplete` name before the copy
begins. Before that, the lock file records its SHA-256, so only the payload of
that very receipt can be taken for an interrupted copy. An installer with the
same bytes or another signed receipt is never enough.
No code downloads, extracts, mounts, launches or installs anything.

After restart, `staged_version(dir)` checks the receipt and pending bytes.
With confirmation, `discard_staged(dir, version)` removes only the matching,
intact staged copy. Its receipt remains the minimum accepted version and
sequence, even after expiry. A stale preview cannot replace a newer stage.
After an interrupted write, a preview ignores the unfinished files and the
next confirmed `stage()` replaces them. Until then they keep their disk space.
A file with unexpected access rights under the payload name is replaced only
if it is empty, as a failed creation leaves it.
Before the first commit this also works if the build no longer trusts the key
that signed the unfinished copy. After it, the committed receipt must stay
trusted by the installed build, so rotate keys with an overlap.
On Unix the directory is synced before each step that depends on the previous
one. Windows has no such barrier here, so power loss there needs a device test.
Any other unexpected file or invalid state requires manual review. Keep the
directory intact on error. This protects against replay from an untrusted
mirror assuming protected local state and an accurate system clock. A local
administrator can replace or erase that state.

## Signed release format v1

Sign the exact UTF-8 JSON file bytes with a dedicated owner-approved Oblique
Ed25519 key. Supply the detached 64-byte binary signature separately. The
verifier uses ring to verify before decoding. JSON must begin with `{`,
fit in 4096 bytes and contain every field below once with no extras.

| Fields | Accepted values |
|---|---|
| `schema`, `app_id` | `oblique.release.v1`, `io.github.folzy1092.Oblique` |
| `repository` | `https://github.com/folzy1092/Oblique` |
| `platform`, `architecture`, `target` | `windows-x64`, `x86_64`, `x86_64-pc-windows-msvc` or `macos-arm64`, `aarch64`, `aarch64-apple-darwin` matching the build |
| `channel`, `version` | Same prerelease track as installed, one of alpha, beta or rc. Strictly newer SemVer in the installer ranges, without build metadata. After a manual install from another track, the earlier receipt still sets the minimum version and sequence |
| `source_commit`, `sequence` | Full 40-digit lowercase Git SHA and strictly increasing positive integer |
| `issued_at`, `expires_at` | Integer UTC Unix seconds. Nondecreasing issue time, valid from issue up to but excluding expiry, maximum lifetime seven days |
| `file` | `Oblique-{version}-{platform}-{first 12 commit digits}` followed by `-setup.msi` or `.dmg`. The selected basename must match exactly |
| `bytes`, `sha256` | Positive length up to 512 MiB and 64 lowercase hex digits covering the entire file |

## Trust and release gates

Verify initial public key fingerprints independently with the owner. Add pins
only through reviewed builds. For planned rotation, authorize a transition
build carrying old and new pins with the old key, then issue a newer release
under the new key. Retire the old pin only after a verified new-key receipt
or an independently reviewed transition preserving replay protection. On
compromise suspend updates and re-establish trust out of band. Never accept
keys from a manifest. Keep private keys in owner custody outside PR builds.

The signed file binds a source commit. Source archive provenance, owner
signing, native signatures and notarization, installation and installed-app
rollback, native filesystem crash tests and independent review remain open.
No public feed or portable archive support is enabled.

Run `cargo test --locked --offline -p oblique-update` and repeat with
`--release`. Fixtures generate temporary in-memory keypairs, inert bytes and
private directories. The Linux test host exercises Windows x64 and Apple
Silicon metadata. It cannot demonstrate native installer behavior.

Local verification on x86_64 GNU/Linux with Rust 1.101.0 passed all 26 cases
in both debug and release builds, plus `cargo fmt -p oblique-update -- --check`
and `cargo clippy --locked --offline -p oblique-update --all-targets -- -D warnings`.
Coverage includes signature and schema failures, clock bounds, both permitted
package targets, excluded targets, replay after discard and restart,
concurrent previews, changed files, link rejection, cancellation and recovery.
