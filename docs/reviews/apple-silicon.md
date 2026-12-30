# Apple Silicon package review

**REL-03 remains open.** The development package from
[run 52630148411](https://github.com/folzy1092/Oblique/actions/runs/52630148411)
targets native Apple Silicon, including M5. The review inspected a saved
copy offline. Physical M5 testing, Developer ID signing, notarization and
Gatekeeper acceptance are outstanding. Recheck the final commit separately.

## Evidence for 75f7d78

The archived commit is `75f7d78d2fd7b2f293f8c36f583c9feec37d69e5`. The
toolchain record names Rust 1.101.0 on `aarch64-apple-darwin`, Darwin 24.6.0
and Xcode 16.4. The outer ZIP and source tree matched the saved receipt
and local Git objects. Obtain a trusted Actions digest independently when
[checking a new download](../PACKAGING.md#check-a-download-before-opening-it).

| File | SHA-256 |
|---|---|
| Actions ZIP | `79e055753519a4671b701352c0e2bd20d8812962b9220a6995838661b73382f2` |
| App ZIP | `7b07b2f0b35e267bc7e7e5d313865c3be52b8a2ff5bf053f5211cb905f9116de` |
| DMG | `d177d13e11af3464e205701fa52b6734e87011647428062c51ad204e7daf5eca` |
| Bundled executable | `a11f2f543e17fb99fc6ec342e13e1ff3c15025e41e45e11ac37f5b4c353773ed` |

* The 22,309,376-byte Mach-O is a thin `MH_EXECUTE` with generic arm64
  subtype. Its `LC_BUILD_VERSION` targets macOS 11.0 with SDK 15.5.
  `LSMinimumSystemVersion` agrees. This records the linker's deployment
  target. Runtime coverage of individual macOS versions remains open.
* The loader is `/usr/lib/dyld`. All 17 direct library paths match the
  manifest and fall under `/System/Library/` or `/usr/lib/`. These include
  AppKit, Security and OpenGL. Runtime loading and GPU support require
  separate tests.
* The CodeDirectory carries `CS_ADHOC` and the app identifier
  `io.github.folzy1092.Oblique`. The CMS slot is empty. A separate SHA-256
  comparison matched 5,400 code pages and the three slots for `Info.plist`,
  requirements and `CodeResources`. An ad-hoc seal gives no publisher trust.
* A separate read-only inspection decoded the UDZO block map, checked the
  partition and master CRCs and read the HFS+ catalog and file extents.
  All 13 file contents and all 19 bundle paths and modes matched the app
  ZIP. The executable mode was `0755`. No downloaded executable ran.

The [offline verifier](../../qa/verify_artifact.py) now checks the CPU
subtype, executable type and permissions, deployment metadata, linked
libraries, loader, ad-hoc identifier and bundle inventory. Its DMG check
covers the recorded digest and container trailer. The page and HFS+
comparisons above were specific to this audit. The [native packager](../../packaging/macos.py)
uses `hdiutil verify`, mounts the image read-only and runs
`codesign --verify --strict`. Future runs also compare the entire mounted
app with its ZIP. Run `python3 qa/packaging_tests.py` for offline regressions.

## Physical M5 acceptance

1. Use a disposable M5 test account with synthetic data only. Record the
   chip model, macOS build, display scale and refresh rate. Check
   `uname -m`, the Rust host and `lipo -archs` on the packaged executable.
   Expect arm64 and a native process in Activity Monitor.
2. Keep Gatekeeper and quarantine intact. For a signed release candidate,
   check Developer ID, the notarization ticket and the result of
   `spctl --assess --type execute --verbose=4 Oblique.app`. Test first
   launch through Finder from both distribution formats. Record any block
   and stop that launch. Use a trusted local build for development tests.
3. The current [visual workflow](../../.github/workflows/visual.yml) builds
   a separate optimized executable with `--release --features lab`. The
   `scaled` layout checks 13 wizard and 16 style frames at 1280 × 720
   logical points with 75% app zoom. This describes the current test
   configuration, separate from the archived package review above.
   Repeat the [capture matrix](../NATIVE_CAPTURES.md)
   on M5 at available scales. Check Retina text, IME, VoiceOver, keyboard
   focus, trackpad input, resize, sleep and resume. Check all six wallpaper
   effects and their fallback. Inspect actual OpenGL support and compare
   [paired timings](../PERF_HARNESS.md) on the same hardware.
4. For a clean distribution build, check first launch, cancel, relaunch,
   settings rollback and removal with disposable profiles. Verify the old
   client and source remain untouched. Lab screenshots cannot establish
   release startup, real account migration or visual parity.
