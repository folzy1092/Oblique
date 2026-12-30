# Dependency notice review

**Distribution review remains open.** Check the ANGLE terms for the Windows
generator inputs, the Apple SDK terms for the bindings and the attribution
required for `dispatch` 0.2.0. Keep the GPL, upstream credits and corresponding source
with the distribution. The number of flags only measures the issues identified
by the [notice generator](../../packaging/notices.py).

## Windows generator inputs and macOS evidence at 420896d

The [Windows build](https://github.com/folzy1092/Oblique/actions/runs/52743432442)
lists `glutin_egl_sys` 0.7.1 and `glutin_wgl_sys` 0.6.1 as the only direct
users of `gl_generator` 0.14.0. Their `build.rs` files request EGL and WGL
bindings. Neither requests a `GL_ANGLE_` or `EGL_ANGLE_` extension. The
[generator](https://github.com/rust-windowing/gl-rs/blob/ea503e8d5fb6d73c6030e6191ce738cd3bf3433e/gl_generator/registry/mod.rs#L148-L162)
only parses the extra XML for these prefixes. Both XML files still enter
the build through `include_bytes!` in `khronos_api` 3.1.0. The portable
ZIP contains no DLLs. This static check cannot identify runtime drivers.

The [gl-rs tree](https://github.com/rust-windowing/gl-rs/tree/f150967b1c44ae888e6676f93f639ebc82771bdc/khronos_api)
pins `api_angle` to [google/angle 7403dd2](https://github.com/google/angle/tree/7403dd2cd3764fe96660fe09892e764e9ae1dbca).
The two extension XMLs under `api_angle/scripts/` matched the upstream blobs byte for byte.

| File in ANGLE | Git blob |
|---|---|
| `scripts/egl_angle_ext.xml` | `e1029bd0035bda38039545842323955fbcde3bf8` |
| `scripts/gl_angle_ext.xml` | `121ec91966ef6a5ce9d9a92e4e82961ab22ba404` |
| [LICENSE](../../packaging/licenses/ANGLE-LICENSE.txt) | `0f65fd60fd68d465a2283378849f16532f5ee4f1` |

On macOS the same run lists the eleven flagged packages below, including
`dispatch` 0.2.0 via `objc2-foundation` 0.2.2. The generator now verifies the
archived `Cargo.toml.orig` against the pinned manifest before reproducing it.
Replaying both inventories with 367 distinct checksum-verified registry
archives retained all 325 Windows and 329 macOS registry SBOM records and
their review flags (one and eleven). Only the Windows aggregate changed,
adding the ANGLE license and source URL. Recheck each new native build.

## Archived development builds

Both downloads from [run 52630148411](https://github.com/folzy1092/Oblique/actions/runs/52630148411)
at `75f7d78d2fd7b2f293f8c36f583c9feec37d69e5` passed the
[artifact verifier](../../qa/verify_artifact.py) against saved receipts and
local Git objects. No installer or downloaded application ran in this review.

| Target | Registry entries | Flagged | Archived DEPENDENCY_NOTICES.txt SHA-256 |
|---|---:|---:|---|
| Windows x64 | 322 | 0 | `259e466c30471f01ab0f0205dce7f08aa21fe65952ea5fce735abfc30e0e8ace` |
| macOS arm64 | 327 | 11 | `3f84eeddda8dece1fcee478fd7b1751c303817845239f4087120c0086c0ef5d4` |

The archived generator reproduced every registry SBOM record and both
notice files byte for byte from 365 distinct cached archives. For each
registry package, the archive SHA-256 matched the build's `Cargo.lock`.
The license expression came from its packaged `Cargo.toml`. Each supplemental
source matched the clean revision in `.cargo_vcs_info.json` and the
[local index](../../packaging/licenses/index.toml).

## Eleven Mac records

The six upstream Git trees were checked at the revisions below. All five
objc2 revisions carry the same [upstream license note](../../packaging/licenses/objc2-LICENSE.md),
Git blob `540ae4c81adb5f64a9f61e222b688880da24300e`. It explicitly raises
the question of redistributing SDK-derived works. The package license
expressions alone cannot settle it.

| Archived package versions | Upstream evidence |
|---|---|
| `block2` 0.6.2 | [b4167b5](https://github.com/madsmtm/objc2/blob/b4167b582b2f75f9a1be75495c41b765344fd03c/LICENSE.md) |
| `dispatch2` 0.3.1 | [8852b42](https://github.com/madsmtm/objc2/blob/8852b424193ca41602281b3d7540d7c8ed51e49a/LICENSE.md) |
| `objc2` 0.6.5 | [d7d2fa2](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md) |
| `objc2-encode` 4.1.0 | [8d214f5](https://github.com/madsmtm/objc2/blob/8d214f5477365ffcbcbb7de058c86ed9a518efb7/LICENSE.md) |
| `objc2-app-kit`, `objc2-core-foundation`, `objc2-core-graphics`, `objc2-core-text`, `objc2-foundation` and `objc2-uniform-type-identifiers` 0.3.2 | [7b1abfd](https://github.com/madsmtm/objc2/blob/7b1abfd750a2cacaea71d6a56ecfb83cb7de560b/LICENSE.md) |
| `dispatch` 0.2.0 | [82d6c7a](https://github.com/SSheldon/rust-dispatch/blob/82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748/Cargo.toml) |

The `dispatch` archive and its [source tree](https://github.com/SSheldon/rust-dispatch/tree/82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748)
lack a license file. Its [Cargo.toml.orig](../../packaging/licenses/dispatch-Cargo.toml.orig)
matches the upstream manifest, Git blob `8cc82a81526484217820b15c59af4bae8fb924fd`.
It names Steven Sheldon and declares MIT. The revised generator includes
that manifest verbatim. It keeps the SPDX MIT template explicitly marked as
a reference and leaves all eleven review flags in place.

## Recheck

Run `python3 qa/packaging_tests.py` for offline regressions. At `41f539f`, replaying
the generator against the archived `75f7d78` inventory left Windows notices
unchanged. This check predates the ANGLE notice addition described above. Mac changes affected the eleven records above and
`objc2-foundation` 0.2.2. In versions 0.2.2 and 0.3.2 the files
`src/copying.rs` and `src/tests/copying.rs` implement and test NSCopying.
The generator now skips those four files and retains the upstream notices.

At `5986812`, running `cargo metadata --frozen --format-version 1 --filter-platform TARGET`
and checking all registry packages with `notices.component` covered 380
packages on `aarch64-apple-darwin` and 379 on `x86_64-pc-windows-msvc`.
This broader graph adds one Mac review item, `objc2-io-surface` 0.3.2
at `7b1abfd`. The Windows graph had zero flagged packages. Check the final
native compiler inventory and installed notices again for each new build.
