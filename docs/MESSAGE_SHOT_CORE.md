# F-03 Message Shot

The desktop client integrates the [Rust compositor](../crates/desktop/src/chats/message_shot/mod.rs)
from PR #1 (`77fbd89`). In a direct chat, open an eligible text message's
context menu and choose **Снимок сообщения…**. The client checks access,
then shows a preview. **Копировать изображение** starts a separate check
and renders a fresh image for the clipboard. Saving a PNG to disk remains
open, as do F-03 and `MOD.exd_message_shot`.

The interaction follows MawGram's `exd_message_shot` and
[AyuGram Desktop Message Shot](https://github.com/AyuGram/AyuGramDesktop/blob/b4ae06c3e4b9831027c863e5dbb0a70fe8b66404/Telegram/SourceFiles/ayu/features/message_shot/message_shot.cpp).
The reference is GPLv3 and credits @Radolyn (2026). Oblique's original
Rust implementation follows the project's GPL-3.0-or-later license.
It composes selected message data without capturing the screen or copying
upstream code or assets.

## Selection and permission checks

1. The [desktop adapter](../crates/desktop/src/chats/shot.rs) binds the
   selection to the account, generation, visible chat and exact loaded
   rows. **Добавить предыдущее** adds the preceding eligible row in the
   loaded history, up to eight rows in total. **Убрать первое** removes
   the oldest selected row. The UI always omits sender names. **The text
   itself may identify people.** The colors follow the current appearance
   unless a light or dark palette is chosen. They are fixed when the preview
   opens, so its copy matches. Times follow the chat's seconds and edit mark
   settings. A date separates rows of different days. Background
   transparency and the visibility of dates and times can be changed. As in
   MawGram, each choice is kept for the next snapshot, even after **Отмена**.
2. Opening the preview, changing the selection or options, and requesting
   a copy each issue a new `CheckShot`. The [Telegram worker](../crates/telegram/src/shot.rs)
   uses [direct chat checks](../crates/telegram/src/documents.rs) and
   fetches the exact selected IDs with `messages.getMessages`. It checks
   plain text eligibility, peer, sender when present, direction, message
   ID, date, visible edit status and body. Missing or changed rows,
   restricted or expiring content, an incomplete response or a failed
   permission check reject the entire selection. The offline lab simulates
   approval for its synthetic fixture.
3. The worker limits each check to 12 seconds. The desktop accepts only
   the current request's result and checks the loaded rows again. It
   rejects a result or completed render at 15 seconds from the request.
   The selection expires 30 seconds after the latest request. Escape,
   cancellation, loss of focus, hiding the selected pane, edits, deletion,
   lock or loss of authorization discard the preview and revoke pending
   checks. Late replies cannot authorize another request.
4. Only a fresh, successful render for an explicit copy reaches
   `egui::Context::copy_image`. The cached preview texture grants no
   permission to copy. A remote change after the final check can still
   race the handoff. Closing the preview cannot recall an image already
   handed to the operating system.
5. After the handoff the notice says «Изображение скопировано.» It cannot
   confirm that the system clipboard took the image. If a requested copy
   is discarded before the handoff, the notice says «Изображение не
   скопировано.» or names a more exact cause, because the clipboard still
   has its old content. A click beside the dialog counts as a loss, since
   it can be the second click on **Копировать изображение**. Escape and
   **Отмена** discard a copy without a notice. So does a lock, which covers
   the notice and then replaces the account state. A preview without a
   requested copy is discarded without a notice.

## Rendering and limits

The compositor validates the entire selection before rasterization. The
caller must supply `ChatAccess::ConfirmedOrdinary` and
`RowAccess::ConfirmedOrdinaryText` for every selected row in the same
nonzero scope. Unknown access, duplicate IDs, unselected rows and mixed
scopes fail the operation. The core orders rows by message ID. It performs
no network, file or clipboard operations.

`render_preview` returns straight-alpha RGBA. The adapter takes ownership
with `Preview::into_rgba` and converts the pixels to an egui image. It
zeroizes this intermediate buffer and the selected text copies it owns
when dropped. This provides no secure erasure guarantee for every copy
in memory, GPU resources or the system clipboard. Keep message text and
preview data out of logs and telemetry. Use only synthetic data in tests.

The [font adapter](../crates/desktop/src/chats/shot/raster.rs) uses a private
egui atlas at one pixel per point. It copies the configured fonts and the
system fonts that egui has found for the chat, in the same order. It does not
search the system itself. Color emoji keep their own colors. The
`TextRasterizer` contract specifies 20 px body text, 16 px sender names and
dates and 14 px timestamps. Missing glyphs, elided text, a full atlas and
invalid or oversized masks fail rendering.

A missing glyph means that no font has the first character of a cluster, so
the chat history would show a box. The font of the first character draws the
rest of the cluster. As in the history, it leaves out a mark it does not have.
For example, «1️⃣» and «за́мок» look like «1» and «замок» if the font has only the
digit and the letters. The invisible variation selectors need no glyph.

The desktop uses a 720 px image width and checks both dimensions against
the device texture limit before preview or copy.

The core supports 1–64 messages, up to 4 KiB per body and 32 KiB of
visible UTF-8 text in total, including visible metadata. Width is limited
to 320–1200 px, height to 8192 px and area to 8,000,000 pixels.
`render_png` renders the supplied selection again and encodes scanlines
in bounded stored DEFLATE blocks. The result contains only IHDR, IDAT
and IEND chunks. The desktop clipboard path uses the raw image.

## Evidence and remaining checks

| ID | Stage | Current evidence and gaps |
|---|---|---|
| MS-01 | Selection | One direct chat and up to eight adjacent loaded rows. Noncontiguous selection is pending. |
| MS-02 | PNG and preview | Standalone tests compare the encoded image with preview pixels. File export is pending. |
| MS-03 | Fonts and layout | Tests cover Russian text, every emoji of the picker, joined and marked characters, missing glyphs and texture limits. Synthetic fonts stand in for system fonts. The color emoji fonts of Windows and macOS, pixel parity and accessibility remain open. |
| MS-04 | Interaction | [Windows checks](reviews/windows-wave2.md) covered one and two messages and cancellation. Tests inspect the egui copy command and the notice of a finished or lost copy without changing the system clipboard. |
| MS-05 | Authority | Scripted reads cover cancellation, incomplete replies and changed permissions between preview and copy. Live Telegram interoperability remains unverified. |
| MS-06 | Other content | Media, avatars, reactions, badges and reply context are omitted. |
| MS-07 | Platforms | Signed packages and comparison on a physical macOS device remain pending. |

Run these checks with cached dependencies and synthetic data. The first
command exercises the desktop adapter, the second tests the scripted
transport and the third runs the compositor in isolation. Its tests also
run in the full desktop binary suite.

```sh
cargo test --locked --offline -p oblique --features lab --bin oblique -- chats::shot:: lock_revokes_shot
cargo test --locked --offline -p oblique-telegram --lib -- account::tests::shot::
cargo test --locked --offline -p oblique --test message_shot_core
```
