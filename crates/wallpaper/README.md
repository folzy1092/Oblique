# Studio wallpapers

This crate implements the six procedural wallpapers from MawGram 0.7.0
for Oblique's native egui_glow desktop renderer. It covers the Studio
portion of UI-11 and F-06. Live wallpaper packs, video decoding, per-chat
video mappings and glass backdrop blur are separate features.

## Desktop contract

Store `Settings` alongside the user's theme with `#[serde(default)]`. Keep
one `Wallpaper::default()` per native window outside persisted settings.
Draw the opaque chat base first. Use the same object for split panes. Keep
the base behind the callback while shaders link or software fallback starts.

```rust,ignore
wallpaper.paint(ui, chat_rect, &settings.wallpaper, theme.accent, palette.dark, palette.motion);
dirty |= wallpaper.settings_ui(ui, &mut settings.wallpaper, theme.accent, palette.dark, palette.motion);
```

Only call the relevant method for the current page. The settings method
draws its own collapsible Russian picker and returns whether to save.
Pass false for motion when system or application motion is reduced.
If a window is hidden in the tray without egui visibility events, skip
drawing it. Call `wallpaper.on_exit(gl)` with the matching context from
`eframe::App::on_exit` while that context is current on its rendering
thread. Dropping a Rust object cannot make a GL context current.

New Oblique profiles default to off, 30 frames/s, 1024 pixels. MawGram
defaults to random on launch. For an explicitly selected import,
`Settings::from_legacy(style, fps, resolution)` maps the following values.

| Key | Values | Import behavior |
|---|---|---|
| `maw_studio_bg_style` | −1 random per launch, 0 off, 1 ribbons, 2 silk threads, 3 titanium, 4 caustics, 5 velvet, 6 chromatic silk | Unknown ids become inactive |
| `maw_studio_bg_fps` | Picker offers 15, 24, 30, 45 and 60 | Clamp to 10–120 |
| `maw_studio_bg_res` | Picker offers 640, 720, 1024, 1280 and 1600 | Clamp longest edge to 480–1920 physical pixels |
| `maw_opt_static_md3e` | Boolean | Call `set_still(true)` to freeze Studio |
| `maw_opt_pause_bg` | Boolean, on by default | Call `set_pause(false)` to keep moving without focus |
| `maw_opt_lite_glass` | Boolean, off by default | Call `set_lite(true)` to limit the animated scene to 720 pixels and 20 frames/s |

These are mapping APIs. The desktop preferences importer must explicitly
allow each key before consuming it. A profile contains numeric controls
and three flags. No external program, shader source, filename or
account content is accepted here.

## Rendering, lifetime and failure

* The 18-second phase clock pauses on loss of focus unless the user turned
  that off. Minimized, occluded, clipped and disabled surfaces request no
  animation wakes in either case. Still scenes
  use phase 0.60 for caustics and 0.35 for the other effects. Timer requests
  are upper targets for the effect. Presentation depends on the host.
* A single RGBA8 render target is reused by the visible window. Split views
  use the same image and different scissor regions. Unchanged images reuse
  their texture even if input drives egui at a higher refresh rate. Growth
  uses 128-pixel chunks up to 1920 × 1920, at most 14,745,600 bytes of
  uncompressed color data before driver overhead. The production GL path
  performs no pixel readback. A second shader samples that image with linear
  filtering and inverts the upstream Qt scanline orientation.
* Production unsafe code is confined to `src/gpu.rs`. The native OpenGL
  3.3 core ABI is accessed through egui_glow's glow context on the painter
  thread. A GL weak reference and thread identity guard ownership. The
  renderer restores program, vertex array, draw framebuffer, viewport,
  blend/scissor enables, unpack buffer, active texture unit and unit-zero
  texture and sampler binding. Shader sources are embedded at build time.
  Objects are released on failure, on the next paint after disabling Studio,
  and at shutdown. A missing or mismatched context leaves disposal to the
  owning context's destruction.
* Compilation is lazy, bounded to six programs and one composite program.
  Drivers advertising ARB/KHR parallel shader compilation can finish work
  asynchronously. Pending links trigger a delayed repaint and time out after
  five seconds. GL submission and linking still run through the current
  painter context. A driver without parallel shader compilation can stall
  on first use. This remains a hardware profiling item.
* Unsupported GL versions, rejected programs, incomplete framebuffers and
  GL errors select the static Rust fallback. The user can retry acceleration.
  A complete loss of the window's GL context still requires host recovery.
  An egui_glow paint callback cannot repair the host's own renderer.
* One lazily started worker draws the fallback and six-tile picker atlas.
  Each has a replaceable pending request, one completed image and an egui
  texture handle. Stale generations are discarded. Cancellation is checked
  between scanlines and shutdown joins the worker. A condition variable
  keeps the idle worker asleep.

## Reproduction

From the integrated workspace with the regenerated lockfile, use

```sh
cargo fmt -p oblique-wallpaper -- --check
cargo clippy --locked -p oblique-wallpaper --all-targets -- -D warnings
cargo test --locked -p oblique-wallpaper
```

The default suite is windowless. On a Linux EGL stand with device enumeration
and OpenGL 3.3, opt into the three additional driver tests. The example
uses Mesa software rendering with its advertised version constrained to
the target API. The optional capture directory must be empty. Only tests
write PPM images. The first image shows six light and six dark renders
in style order. The second shows the native picker with stock egui styling.

```sh
mkdir studio-captures
OBLIQUE_WALLPAPER_CAPTURE=studio-captures \
  LIBGL_ALWAYS_SOFTWARE=1 MESA_GL_VERSION_OVERRIDE=3.3 MESA_GLSL_VERSION_OVERRIDE=330 \
  cargo test --locked -p oblique-wallpaper -- --include-ignored --nocapture --test-threads=1
```

On 2026-12-29 UTC, the Linux x86-64 stand used Rust 1.101.0 and Mesa
25.0.7 llvmpipe (LLVM 19.1.7). All 12 portable and 3 opt-in tests passed.
At 160 × 96 with accent `#5F7ECF`, the per-case RGB mean absolute error
between fixed-phase GL and Rust software images ranged from 0.240 to
0.346 on a 0–255 scale. Split and unsplit images matched byte for byte.
The tests exercised changing phase and accent, GL state restoration, clipping,
resize, turning off, shader rejection, fallback, retry and shutdown. A
Windows x64 MSVC cross-target Clippy check passed. These are synthetic
renderer checks. Original-client screenshot parity, Windows x64 runtime,
Apple Silicon M5 runtime and high-refresh performance remain unverified.
See [source and license notices](THIRD_PARTY_NOTICES.md).
