# Studio wallpaper notices

## Adapted source

Copyright (c) 2014-2026 The Telegram Desktop Authors. Credit to the MawGram
contributors for Studio wallpapers. SPDX `GPL-3.0-or-later`.

The source is [MawGram 0.7.0, Telegram/SourceFiles/extera/maw_studio_bg.cpp](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_studio_bg.cpp)
at commit `005e8da85278b1840fb67e38e31a21a6d253cd76`,
Git blob `a746791f5b6f59848c3587e383e153400537876f`, file SHA-256
`2a3ef74b3f7c2753e8305d55953aec33b802ce268483ddfc4c152a3598b37841`.
The Oblique authors adapted the following files on 2026-12-29.

| Local source | MawGram source | Changes |
|---|---|---|
| `src/shaders/common.glsl` | `kCommonFrag` | GLSL 330 core output, native RGBA, no Qt byte swap, square helper |
| `src/shaders/ribbons.glsl` | `kFragBodies[0]`, Sculpted Fan Ribbons | Explicit output and defined squaring for a signed rim argument |
| `src/shaders/silk.glsl` | `kFragBodies[1]`, Brushed Optical Silk | Explicit output and defined squaring for the three fold arguments |
| `src/shaders/titanium.glsl` | `kFragBodies[2]`, Liquid Titanium Folds | Explicit output and defined squaring of the horizon argument |
| `src/shaders/caustics.glsl` | `kFragBodies[3]`, Crystal Lens Caustics | Explicit output |
| `src/shaders/velvet.glsl` | `kFragBodies[4]`, Velvet Glass Contours | Explicit output |
| `src/shaders/chromatic.glsl` | `kFragBodies[5]`, Ethereal Chromatic Silk | Explicit output, square helper and nonnegative inputs for crest powers |
| `src/cpu.rs` | Studio palette, tone mapping, dithering and six renderer functions | Safe Rust, GPU equations for rotations, field updates, dispersion and tinting, row cancellation |
| `src/settings.rs`, `src/lib.rs` | `kPresets`, `ShowPickerBox`, `AdaptiveRenderSize`, `RunGpuLoop` | Preset names, ids, timing and controls adapted to native egui, bounded import and opt-in defaults |

The implementation of the OpenGL renderer, full-screen triangle, composite
shader, cache, worker, tests and egui layout is new Oblique code. The original
file has no separate file-level copyright header. The upstream
[LEGAL](../../LEGAL) and [LICENSE](../../docs/LICENSE.MawGram) apply to the
covered upstream work. The upstream OpenSSL linking exception is limited
to the portions it covers. No such exception is added to Oblique's own code.
Retain these notices and the [GNU GPL](../../LICENSE). When distributing a
binary, provide its complete corresponding source including the shaders and
build scripts under the applicable GPL terms. There is no warranty.

## Crate dependencies

Versions below match the workspace lock at implementation. The Rust sources
are unmodified. Keep applicable copyright, license and NOTICE texts in
distributed packages, including for transitive dependencies.

| Component | Version | SPDX | Purpose |
|---|---|---|---|
| [egui](https://github.com/emilk/egui) | 0.38.1 | MIT OR Apache-2.0 | UI and image handles |
| [egui_glow](https://github.com/emilk/egui/tree/main/crates/egui_glow) | 0.38.1 | MIT OR Apache-2.0 | Native paint callback |
| [glow](https://github.com/grovesNL/glow) | 0.17.0 | MIT OR Apache-2.0 OR Zlib | OpenGL bindings re-exported by egui_glow |
| [serde](https://github.com/serde-rs/serde) | 1.0.230 | MIT OR Apache-2.0 | Preference encoding |
| [serde_json](https://github.com/serde-rs/json) | 1.0.157 | MIT OR Apache-2.0 | Tests |
| [glutin](https://github.com/rust-windowing/glutin) | 0.32.3 | Apache-2.0 | Linux-only offscreen test context |

The native application uses the OpenGL implementation supplied by the OS
or installed driver. This crate does not ship a graphics driver or Qt.
