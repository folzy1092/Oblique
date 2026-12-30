# Notices

Oblique is an independent unofficial Telegram client, licensed GPL-3.0-or-later.
The Telegram Desktop Authors (2014–2026), MawGram, exDesktop, exteraGram and
AyuGram contributors retain the rights to their respective work. We use
[MawGram 0.7.0](https://github.com/folzy1092/MawGram/tree/005e8da85278b1840fb67e38e31a21a6d253cd76)
as a behavioural and settings compatibility reference. [LEGAL](LEGAL) and
[LICENSE.MawGram](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/LICENSE)
preserve its upstream notices verbatim. The license is at `docs/LICENSE.MawGram`
in the source tree and `LICENSE.MawGram` beside this file in packaged builds.
The upstream OpenSSL exception concerns the covered upstream code only.
No Telegram logo, upstream application credentials, Python SDK or compiled
MawGram client is included. The Oblique source file `docs/mawgram.gitlinks`
lists the reference tree's submodules for inventory purposes only.

The HSL palette in crates/desktop/src/theme.rs adapts the tonal roles from
[mawwki/lib_ui, style_core.cpp](https://github.com/mawwki/lib_ui/blob/71a6895cd9a525109865867744d6479470082fab/ui/style/style_core.cpp)
at 71a6895cd9a525109865867744d6479470082fab to Rust and egui colors.
Copyright (c) 2014–2026 The Telegram Desktop Authors. GPL-3.0-or-later.
The user interface and settings rules were written for Oblique. Their
reference is the MawGram snapshot above, including extera_config.cpp and
maw_presets_store.cpp. They do not include the original executable.

The Rust chat view and theme in `crates/desktop/src/chats.rs` and `theme.rs`
adapt the following details from `Telegram/SourceFiles/` in MawGram 0.7.0
(`005e8da`). Credit to the MawGram contributors and The Telegram Desktop
Authors under GPL-3.0-or-later.

* Hover interpolation uses the SpatialDefault curve parameters from
  `extera/maw_motion.h`.
* Glass bubble fills and optional outline colors follow `PaintGlassBubble`
  in [extera/maw_glass.cpp](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_glass.cpp#L1203-L1287).
  Standalone bubbles use `CornerRadius` from that file and the rule for
  large corners in [ui/chat/message_bubble.cpp](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/ui/chat/message_bubble.cpp#L353-L369).
* [ui/chat/chat.style](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/ui/chat/chat.style)
  defines `bubbleRadiusLarge` (16px) and `msgMaxWidth` (430px). Oblique
  adapts the default width limit for plain text bubbles from
  [history/view/history_view_message.cpp](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/history/view/history_view_message.cpp#L6989-L6997).

The local secret classifier in `crates/desktop/src/paste_guard/detect.rs`
adapts [MawGram's LooksLikeSecret](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_safety.cpp)
to bounded Rust string and [regex](https://github.com/rust-lang/regex) 1.13.2
checks. Credit to the MawGram contributors and The Telegram Desktop Authors
under GPL-3.0-or-later. The Rust regex library uses MIT OR Apache-2.0.

The radial meshes in `crates/desktop/src/avatar.rs` adapt the nine shapes
and eight-second rotation of MawGram contributors'
[AvatarShapePath](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_glass.cpp#L725).
GPL-3.0-or-later. The Rust implementation caches unit paths, samples arcs
and Bézier curves, draws a coverage fringe, and pauses on focus loss.

The parser and lab preview in `crates/supporters` implement the compact
format and UI behaviour documented by MawGram contributors in the separate
[supporter arrows branch](https://github.com/folzy1092/MawGram/blob/266d21cb19a2b61c7c6d47a53562ecb2e5007723/docs/EXTERNAL_SUPPORTER_BADGES.md)
at `266d21cb19a2b61c7c6d47a53562ecb2e5007723` (GPL-3.0-or-later).
Credit to AyuGram and exteraGram contributors for the convention. The Rust
code and open diagonal arrow are original. No third-party image, list,
endpoint or issuer key is included. The crate uses the existing egui,
serde and serde_json dependencies listed below.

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
| `crates/wallpaper/src/shaders/common.glsl` | `kCommonFrag` | GLSL 330 core output, native RGBA, no Qt byte swap, square helper |
| `crates/wallpaper/src/shaders/ribbons.glsl` | `kFragBodies[0]`, Sculpted Fan Ribbons | Explicit output and defined squaring for a signed rim argument |
| `crates/wallpaper/src/shaders/silk.glsl` | `kFragBodies[1]`, Brushed Optical Silk | Explicit output and defined squaring for the three fold arguments |
| `crates/wallpaper/src/shaders/titanium.glsl` | `kFragBodies[2]`, Liquid Titanium Folds | Explicit output and defined squaring of the horizon argument |
| `crates/wallpaper/src/shaders/caustics.glsl` | `kFragBodies[3]`, Crystal Lens Caustics | Explicit output |
| `crates/wallpaper/src/shaders/velvet.glsl` | `kFragBodies[4]`, Velvet Glass Contours | Explicit output |
| `crates/wallpaper/src/shaders/chromatic.glsl` | `kFragBodies[5]`, Ethereal Chromatic Silk | Explicit output, square helper and nonnegative inputs for crest powers |
| `src/cpu.rs` | Studio palette, tone mapping, dithering and six renderer functions | Safe Rust, GPU equations for rotations, field updates, dispersion and tinting, row cancellation |
| `src/settings.rs`, `src/lib.rs` | `kPresets`, `ShowPickerBox`, `AdaptiveRenderSize`, `RunGpuLoop` | Preset names, ids, timing and controls adapted to native egui, bounded import and opt-in defaults |

The implementation of the OpenGL renderer, full-screen triangle, composite
shader, cache, worker, tests and egui layout is new Oblique code. The original
file has no separate file-level copyright header. The upstream
[LEGAL](LEGAL) and `LICENSE.MawGram` apply to the covered upstream work.
The upstream OpenSSL linking exception is limited to the portions it covers.
No such exception is added to Oblique's own code.
Retain these notices and the [GNU GPL](LICENSE). When distributing a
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

# Windows graphics build inputs

Copyright 2018 The ANGLE Project Authors. All rights reserved.
The [khronos_api 3.1.0](https://crates.io/api/v1/crates/khronos_api/3.1.0/download)
build dependency includes unmodified `scripts/egl_angle_ext.xml` and
`scripts/gl_angle_ext.xml` from [ANGLE 7403dd2](https://github.com/google/angle/tree/7403dd2cd3764fe96660fe09892e764e9ae1dbca/scripts).
Preserve the [three-clause BSD license (BSD-3-Clause)](https://github.com/google/angle/blob/7403dd2cd3764fe96660fe09892e764e9ae1dbca/LICENSE)
and disclaimer reproduced in the Windows `DEPENDENCY_NOTICES.txt`.
Review applicability to generated and distributed material before publication.

# macOS package authors

The `package.authors` fields in the published `Cargo.toml` files credit
Mads Marquart for [block2 0.6.2](https://crates.io/api/v1/crates/block2/0.6.2/download),
[objc2 0.6.5](https://crates.io/api/v1/crates/objc2/0.6.5/download) and
[objc2-encode 4.1.0](https://crates.io/api/v1/crates/objc2-encode/4.1.0/download).
[dispatch2 0.3.1](https://crates.io/api/v1/crates/dispatch2/0.3.1/download)
credits Mads Marquart and Mary.
[dispatch 0.2.0](https://crates.io/api/v1/crates/dispatch/0.2.0/download)
credits Steven Sheldon.

The Apple SDK redistribution terms and the copyright notice for `dispatch`
0.2.0 still need confirmation. See `DEPENDENCY_NOTICES.txt` in the package
for the upstream evidence and archive checksums.
