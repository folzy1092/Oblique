# F-03 Message Shot

The Windows branch integrates the isolated compositor from PR #1
(`bf4893a`) in `crates/desktop/src/chats/shot.rs`. Only explicitly selected
ordinary text from a single direct chat is eligible. The desktop limit is
eight adjacent messages. Both preview and clipboard copy require a new
check of chat access and row contents. The offline lab simulates that
check. See [Windows verification](reviews/windows-wave2.md) for limitations.
F-03 remains open.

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
coverage and remaining image budget. The native font adapter in
`chats/shot/raster.rs` uses the egui font atlas. Isolated compositor tests
use deterministic synthetic masks. The standalone PNG encoder streams
bounded DEFLATE blocks and image checksums from scanlines. The desktop
clipboard path uses the raw pixel buffer.

Caps: 64 rows, 4 KiB per body, 32 KiB visible text total, 320–1200 px width,
8192 px height, 8,000,000 pixels (32 MB RGBA), bounded font rasterizer
inputs and output. Failures are typed and do not contain user text or
identities. Alpha coverage and bubble geometry are independently checked.
In-memory encoding reserves bounded output and does not allocate another
whole filtered raster.

## Integration and remaining checks

| ID | Stage | Current evidence and gaps |
|---|---|---|
| MS-01 | Selection | One direct text row plus up to seven previous rows. Noncontiguous selection is pending. |
| MS-02 | PNG and preview compositor | The UI renders pixels in memory. PNG encoding is covered by isolated tests only. |
| MS-03 | Fonts and layout | egui glyph rasterization with missing-glyph and device texture guards. Pixel parity and accessibility are pending. |
| MS-04 | Interaction | Context menu, hidden names, time and theme options, transparency, cancellation and explicit image copy. Disk save is pending. |
| MS-05 | Authority | Scripted reads check direct peer permissions and exact messages twice for a copy. Real Telegram and races after the final check remain unverified. |
| MS-06 | Other content | Media, avatars, reactions, badges and reply rendering remain unsupported. |
| MS-07 | Platforms | Signed packages and macOS device comparison pending. |

The desktop tests exercise the authorization flow with a synthetic model.
The second command below reruns the isolated core tests as a standalone
Cargo target. These overlap with tests in the application binary.

```sh
cargo test --locked -p oblique --features lab --bin oblique -- shot
cargo test --locked -p oblique --test message_shot_core
```
