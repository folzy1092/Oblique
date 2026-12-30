# F-03: Message Shot, isolated rendering core

**Status: partial implementation, not exposed by the UI.** Base
`8f4cfc5e83c11d35e181c9d9e62ce3c84d991f72`. The parallel `windows-local`
branch at `dbdac7e99ed6a47df2124fdbf7f25a0dc8ebc459` owns the desktop
chat entry points, state and manifest; this work does not edit them or
`Cargo.lock`. SCOPE F-03 and PARITY_MATRIX MOD.exd_message_shot remain
open. The future UI must not export real messages until its permission
adapter is verified.

## Contract and reference

Like the existing MawGram `exd_message_shot` and
[AyuGram Desktop Message Shot](https://github.com/AyuGram/AyuGramDesktop/blob/b4ae06c3e4b9831027c863e5dbb0a70fe8b66404/Telegram/SourceFiles/ayu/features/message_shot/message_shot.cpp),
the intended interaction is select messages → render a dedicated preview
→ explicitly copy/save a PNG, not a screen capture. The reference is
GPLv3, its source credits @Radolyn (2026). This core is an original Rust
implementation of the visible idea; no upstream code or assets were
copied. It follows Oblique's GPL-3.0-or-later licensing.

The new core composes ordinary selected text only: one account, one chat,
one loaded history generation, chronological ID order, compact incoming
and outgoing bubbles, two readable solid palettes or a transparent
background, optional author/timestamp visibility. Hiding author names is
**metadata-only**: the exact body can still identify people. No fabricated
avatar, sender name, date, reaction, badge, font fallback or media preview
is added.

The call site must supply explicit positive authorization for the current
ordinary chat **and** every loaded selected ordinary text row. Absence of
a protected flag is not an authorization. Unknown, unselected, missing,
protected, secret, ephemeral, expired/deleted, unsupported, duplicate,
cross-account/chat or stale generation rows reject the entire selection
before any rasterization. No retrieval or network requests occur. Locked,
disconnected or unknown account state cannot be treated as authorized.

`render_preview` returns straight RGBA; `render_png` rerenders a supplied
fresh selection using the same options and typography. They do not read
or write files, post messages, call the network, copy to the clipboard or
retain real chat data. PNG contains only image chunks (no text or identity
metadata). The UI must clear its preview buffers and
zero lifecycle-managed copies when the account locks or changes, messages
disappear/edit, authorization changes, or selection is cancelled. It can
transfer preview pixels via `Preview::into_rgba` without creating another
copy and use the desktop's existing zeroization facilities. This isolated
core does not guarantee secure erasure of memory, GPU pixels or encoded
bytes returned to the adapter. Before copy/save the controller must resolve the selected
IDs again, obtain fresh permissions and rebuild from the currently loaded
rows. It must not export the existing preview after reauthorization has
failed. Do not retain selected texts after close, log/export previews to
telemetry, use a real chat in tests, or expose an OS screenshot bypass.

## Typography and resource gates

The core accepts a trusted local `TextRasterizer` contract with explicit
role/font sizes (20/16/14 px), max width and height. The adapter must
shape and wrap the complete string with existing egui font definitions
and reject unsupported glyphs or resource overflow explicitly, never
truncate or silently return a simplified fake font. Core checks mask size,
coverage and remaining image budget. The native font adapter is **not
implemented yet**; unit tests use deterministic synthetic coverage masks
only. Native PNG composition is dependency-free: RGBA rows, PNG filters
None, CRC, zlib/Adler and bounded stored DEFLATE blocks streamed from
scanlines. This intentionally trades PNG size for a tiny isolated codec and
predictable memory; the production adapter can later use the workspace's
existing PNG encoder once lockfile ownership is resolved.

Caps: 64 rows, 4 KiB per body, 32 KiB visible text total, 320–1200 px width,
8192 px height, 8,000,000 pixels (32 MB RGBA), bounded font rasterizer
inputs and output. Failures are typed and do not contain user text or
identities. Alpha coverage and bubble geometry are independently checked.
In-memory encoding reserves bounded output and does not allocate another
whole filtered raster.

## Remaining integration and acceptance

| ID | Stage | Status / proof required |
|---|---|---|
| MS-01 | Selection policy | Isolated core tested on synthetic data; real authority adapter not wired |
| MS-02 | PNG and preview compositor | Native Rust isolated tests, not connected to app |
| MS-03 | Existing egui shaping + actual theme, layout/scale, accessibility | Pending after shared UI merge |
| MS-04 | Selection toolbar and keyboard, preview options, explicit clipboard/save, cancel/lock/deletion invalidation | Pending |
| MS-05 | Direct/chat-level permission proof for loaded messages, freshness and authorization checks, recheck at handoff | Pending; current TextKind::Plain/transport filtering is insufficient |
| MS-06 | Media, avatars, reactions, badges, reply rendering, protected-content rejection | Unsupported; separate review required |
| MS-07 | Native Windows/macOS signed package tests, real visual comparison on synthetic fixture | Pending |

After the concurrent branch lands, the integration owner should attach
the module from `chats.rs`, reuse the current history and existing
font/theme layout, make the first copy/save path reachable only when
MS-04–05 are proven and preserve the ordinary message actions. Verify
single/multiple/noncontiguous selection, both theme modes, transparent
background, long Russian and Latin text, Unicode shaping, exact selected
order, clipboard/save dialogs, cancellation and authorization revocation.

A new Cargo-discovered integration test target
`crates/desktop/tests/message_shot_core.rs` includes the same isolated
module without adding it to the application or changing the manifest or
lockfile. Once the pinned workspace toolchain is available, run
`cargo test --locked -p oblique --test message_shot_core`.

Offline standalone tests (no Cargo.lock changes, no Telegram session):

```sh
rustc --edition 2024 --test crates/desktop/src/chats/message_shot/mod.rs -o /tmp/message-shot-core-tests
/tmp/message-shot-core-tests
```

The project's pinned native toolchain and device UI have not been tested
by this isolated pass. Do not change the F-03 status to verified.
