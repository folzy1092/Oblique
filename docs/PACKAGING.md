# Development packages

Only test prereleases with synthetic data in a disposable OS user account.
Keep the existing client, account sessions and data in place. These builds
have no owner signature, trusted update metadata or approval for production.
Do not disable SmartScreen, Gatekeeper or antivirus checks.

## Build from the source commit

Use a clean Git checkout with Git, Python 3.11+ and rustup. Rustup reads
`rust-toolchain.toml`. Cargo resolves `Cargo.lock` before a frozen release build
of the desktop binary with the lab feature disabled. Use a native host for each row.

| Target | Build command | Tools and output |
|---|---|---|
| Windows x64 | `python packaging/build.py --platform windows-x64` | MSVC, Windows SDK x64 resource compiler, WiX 3.14.1. Per-user MSI and portable ZIP |
| Apple Silicon | `python3 packaging/build.py --platform macos-arm64` | Xcode and system tools. App ZIP and DMG |

The [native workflow](../.github/workflows/native.yml) selects Windows x64
and Apple Silicon. The Mac artifact is a thin arm64 build for devices such as
the M5. The build checks Mach-O headers, the native Rust host and lipo output.
The [workflow matrix](../.github/workflows/native.yml) uses `windows-2022`
and one of `macos-15` or `macos-26`. These labels specify CI environments.
The previously [inspected Apple executable](reviews/apple-silicon.md)
recorded a deployment target of macOS 11.0. Each build needs its own
inspection. A minimum supported macOS or Windows version has yet to be
established by installation and runtime tests on physical devices.

The [Windows MSI](../packaging/oblique.wxs) allows same-version upgrades.
An older build can replace a newer build with the same MSI version.
Keep comparisons in separate disposable OS users or virtual machines.
Use a fresh directory for each portable package. Portable packages can
still share user data when launched by the same OS user.

Each directory under `dist/` contains packages, a Git source archive with
build scripts, CycloneDX 1.6 SBOM, JSON build manifest and `SHA256SUMS.txt`.
Names include the prerelease version, native platform, short commit and
`dev-unsigned`. Existing output for the same commit is preserved. Compare
the full source commit and lockfile hash to a trusted checkout and verify
`sha256sum --check SHA256SUMS.txt` in that directory. On macOS use
`shasum -a 256 -c SHA256SUMS.txt`. On Windows compare the output of
`Get-FileHash -Algorithm SHA256 .\*.msi,.\*.zip` with the listed hashes.
Checksums detect corruption. They cannot authenticate a malicious replacement.
No wrapper starts the old client or downloads an update.

### Check a download before opening it

From a trusted checkout containing the build commit, run the following command
with the original, unmodified Actions ZIP, its SHA-256 from the authenticated
Actions run and the full commit from that run. The ZIP's own checksum list
cannot establish provenance.

```text
python qa/verify_artifact.py ARTIFACT.zip ACTIONS_SHA256 COMMIT
```

Use `python3` on macOS. The default check reads the archive without writing
files. Add `--output NEW_DIRECTORY` to save the six verified outer files in a
new directory. The [independent review](reviews/packaging.md) describes the
evidence and limits. Keep native OS protections enabled.

The installed notices carry the GPL, original attribution, Rust dependency
sources, versions, license expressions, available license texts and hashes.
The SBOM uses actual Cargo compiler artifacts, including build dependencies.
It excludes operating system libraries. Its dependency edges come from Cargo
metadata filtered to those artifacts. Missing archive texts are flagged for
review. The macOS manifest distinguishes the original Cargo binary from the
locally ad-hoc sealed executable in the app. There is no Developer ID or
notarization. Rebuilding from a pinned commit does not imply byte-identical
MSI, DMG or native toolchain output.

## Tests and boundaries

Run `python3 qa/packaging_tests.py` for offline cases. Run
`cargo deny --locked --config packaging/deny.toml check advisories licenses sources`
with cargo-deny 0.22.3 for both desktop targets. The Actions check pins
the scanner archive by SHA-256. The RustSec database is refreshed on each run.
The Linux integration lockfile
`8544e641c4a2e613f41e66245ad0f8766e1fe2aca204e3d64b4899a68dd78afc`
passed that command with secret-service 5.1.0 and zbus 5.19.2 after the
earlier 4.4.0 dependency triggered RUSTSEC-2026-0724. Recheck every lock change.

* The Windows installer writes `%LOCALAPPDATA%\Oblique`, its own HKCU marker
  and Start menu shortcut. Its UpgradeCode is
  `DAFC5AF5-862E-4EB1-8C44-B0EB4C0EAB14`. MSI version numbers encode prerelease
  ordering. Replacements within one prerelease are allowed for dev testing.
  The portable package requires no installer and uses the same per-user
  Oblique data directory. Do not start both on one profile. The Actions-only
  test compares every installed file against the portable ZIP. It checks
  repair of a missing README, removal of the application files, shortcut
  and registry marker, and preservation of two unrelated files.
* macOS verifies the CPU, library paths, local seal and mounted read-only DMG.
  The packager compares the ZIP and mounted app file by file, including modes.
  The [Apple Silicon review](reviews/apple-silicon.md) records the inspected
  deployment target and remaining M5 acceptance checks.
  The bundle declares camera and microphone purpose strings. Device access,
  calls and screen recording still require separate implementation, user consent
  and testing.
Uninstall only Oblique through the applicable package manager or remove
its standalone application files. Keep profiles and migration sources.
No association, sign-out, profile import, service or automatic updater is
installed. Verify real cross-version upgrades, interrupted installs, rollback,
permissions, high-DPI input and native display behaviour before any release.

[Checks](../.github/workflows/ci.yml) runs on pull requests and manual dispatch.
Pull requests use `macos-26` for Rust checks. When a job expires in the
hosted Apple Silicon queue, a manual run can select the other arm64 image
(`macos-15` or `macos-26`). The runtime architecture check applies to both.
Record the new run ID and ensure it tested the intended commit.
[Native packages](../.github/workflows/native.yml) is manual on the project's
main branch. Select one platform from the table or `all`. Only the selected
build directory is uploaded as a three-day Actions artifact. Anyone with
repository read access may download those test files. Neither workflow creates
a release, tag, publication or signature.

## License evidence

[The supplemental index](../packaging/licenses/index.toml) binds 50 registry
package versions to 17 crate source revisions and the ANGLE submodule.
It records upstream URLs and SHA-256 for the unmodified license texts.
The packager verifies the archive hash from
Cargo.lock, checks the clean revision in the archive's `.cargo_vcs_info.json`,
and checks each supplemental text before using it. These files are local.
Packaging does not fetch legal documents from moving branch heads.

A stand containing the desktop workspace and `oblique-media` resolved 520
distinct registry archives across the initial four metadata graphs (including two historical targets). They include
dev and build dependencies. The actual binary-specific SBOM selects compiled
packages only. All 520 archive checksums and indexed revisions matched.
All targets passed the same source, license and RustSec checks with the media
dependencies added. The desktop audio backend loads WASAPI on Windows and CoreAudio on macOS. Symphonia and its MPL-2.0 decoders are used unmodified.
Download links and SHA-256 for their exact sources accompany the program.

The packager includes plural notices, author lists and third-party attribution
files. It also checks and reproduces pinned copyright and license excerpts from
the Adobe glyph tables, Unicode property data, Khronos registry inputs and
cpubits README. A change to those inputs requires a review of the new ranges.
The CycloneDX metadata records a SHA-256 of the exact aggregated notice file.
Verify it against the SBOM in the checked artifact. This checks integrity only.

On Windows, `khronos_api` embeds two ANGLE extension XML files. The published
crate omits the BSD license they reference. The packager checks both files
in full against the pinned submodule and includes its unmodified
[license](../packaging/licenses/ANGLE-LICENSE.txt) alongside their headers.
The reviewed EGL and WGL build scripts do not request those extensions.
Review the applicable terms before distribution.

Two macOS questions remain open for distribution review.

* The [objc2 license note](../packaging/licenses/objc2-LICENSE.md) discusses
  redistribution of Apple SDK-derived bindings. Preserve the note, consult the
  applicable Apple agreements and confirm the obligations before publication.
* [dispatch 0.2.0](https://github.com/SSheldon/rust-dispatch/blob/82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748/Cargo.toml)
  declares MIT and credits Steven Sheldon. Its source revision has no license
  text. The packager checks the [original manifest](../packaging/licenses/dispatch-Cargo.toml.orig)
  against the archive. The notices reproduce it and identify the standard
  SPDX MIT template as a reference. Obtain
  confirmation of attribution requirements before distribution.

The SBOM flags the affected dependencies. The [notice review](reviews/notices.md)
records the exact revisions and verification results for both platforms.
License metadata and scanner results do not constitute legal clearance.

## First launch on an isolated runner

After artifacts are saved, the Apple Silicon check validates the final ZIP
and ad-hoc seal, then looks for a stable, visible application window and the
private application directory in a temporary home. Windows verifies and runs
the executable from the portable archive with no arguments, looks for a
responsive Oblique window and requests an ordinary close. The MSI installation
test verifies the same executable hash. Windows first uses the installed
graphics driver. An early exit triggers a recorded warning and a retry with
a fixed software OpenGL driver only in a temporary test directory. An
unsuccessful host-driver launch remains an open compatibility issue even if
software rendering succeeds. The archive contains no extra graphics driver.

Each probe launches the same executable twice. Both windows must be
visible. The application data directory must remain empty and keep its
identity and modification time across observations. On macOS the probe
matches the PID, bundle ID and executable before requesting normal quit
through AppKit. On Windows it rechecks the PID and thread that own the
window before sending WM_CLOSE. Each successful launch must exit with
code zero. File checks run before launch, between runs and after exit.
Signals are reserved for cleanup after a failed probe.

Both checks require a clean, disposable hosted machine. Neither enters a
passphrase, opens the user's profile, or requests a Telegram connection.
These checks do not establish code-signing trust, OS download consent,
interactive login, physical device performance or migration compatibility.
See [first-run checks](FIRST_RUN.md) for the separate offline acceptance steps.
