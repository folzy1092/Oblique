# Attachments audit, `folzy1092/Oblique`

- **Commit:** `a0596990af53eda35a91218bfbbd32a2bbf853fe` (`origin/main`). All paths and line numbers refer to it.
- **Method:** reading the code, tests, docs and the pinned dependency sources (egui, epaint, eframe, rfd, image). No build, no test run, no network, no real profile. Every finding is a static trace; none was reproduced in a running client. One script read the character tables of the fonts bundled with egui (finding A3).
- **Feature surface:** the client cannot send files at all. It receives one `.txt`, `.png` or `.jpg/.jpeg` document up to 256 KiB from a private chat with a user. Text is saved through a system dialog, images open in memory. "Message snapshot" renders text messages into an image for the clipboard. So the parts of the task about upload, changed source files, double sending and wrong recipients have no code to audit yet.
- **Not repeated here:** a failed `Download` has no scope of its own and can clear a newer selection (`crates/telegram/src/lib.rs:1029`). Below it is called "the known scope defect".

No P0 or P1 was found.

## P2

### A1. A slow but working connection: opening a file disconnects the account

**Where:** `crates/telegram/src/documents.rs:296-298`, `crates/telegram/src/account.rs:368-398`, `crates/desktop/src/app.rs:1073-1087`.

**Steps**
1. Use a slow proxy or mobile link: average reply time above about 1 s, or throughput below about 140 kbit/s.
2. Click a PNG, JPEG or text file of about 256 KiB. For text, also choose a destination.

**What happens.** The whole transfer has one limit of 15 s. A 256 KiB file needs 14 requests one after another: 2 for the first permission check, then 3 for each of four 64 KiB ranges. When the limit passes, `download` returns `Failure::Timeout`, although every single request was being answered. The account loop counts any `Timeout` as a broken connection (`transient`, lines 376-381), drops the connection and sends `Auth::Offline`. The window jumps to the login page and all loaded chats are cleared. The client reconnects after 1-2 s. Trying the same file again repeats this every time.

**What should happen.** The file action fails with a message. The connection and the open chats stay.

**Why nothing prevents it.** The only exemption is `edit_timeout`, for `FailureScope::Edit` (368-370). `command_refused` covers only `Failure::Server` (374-375). The limit for a single request is separate and longer: 30 s (`crates/telegram/src/wire.rs:18`). Tests in `account/tests/documents.rs` call `command()` directly and never run the account loop. The independent review reports disconnects caused by `Server` and by `getDifference` errors (CR-T13, CR-T18), not this one.

**Also affected:** `CheckShot` has its own 12 s limit with the same result (`crates/telegram/src/shot.rs:61, 92-93`). It needs only two requests, so it takes a much slower link.

**Minimal fix.** Map these two outer limits to a failure that is not `transient`, or exempt `Download` and `Shot` the way `Edit` is exempted. A 30 s timeout of a single request can keep closing the connection. A limit without progress per range would suit slow links better than one total limit.

**Test.** Run `run_with_transport` with a scripted transport and paused time, each reply taking 1.2 s. Send `Download` for a 256 KiB document. Expect one failure event, no `Auth(Offline)`, and a following `History` command answered on the same connection.

### A2. Double-clicking an image opens the preview and closes it at once

**Where:** `crates/desktop/src/attachment/preview.rs:180-209`, `crates/desktop/src/chats.rs:1172-1176` and `1301-1303`.

**Steps.** Double-click an image file in a chat, as people do in most file lists. The pointer must be outside the small centred card.

**What happens.** The first click opens a modal in the same frame and sends the download. While loading, the card holds only a name, a spinner and a button; the rest of the window is backdrop. The second click lands on the backdrop. egui's `ModalResponse::should_close()` returns true for a backdrop click, so the preview is dropped. The worker then sees the revoked ticket and returns `Stale`. Through the known scope defect this shows "Аккаунт или экран изменился. Повторите действие в нужном чате.", which is wrong and confusing.

If the picture is already displayed by the second click, its larger card can absorb that click, so the fault depends on network speed and pointer position.

**What should happen.** The preview stays open.

**Why nothing prevents it.** `chats/double_click.rs:53` ignores rows with a document, but only for the configurable double-click action. `choose` ignores a second call while a preview exists (`attachment.rs:50`), but the second click never reaches the message. `attachment/tests.rs` sends single clicks only.

**Minimal fix.** Ignore backdrop clicks for the system double-click interval after opening, or until the image is ready. Keep Esc and the button.

**Test.** In the existing egui test, send press/release twice at the bubble position within 200 ms and expect `save_document` to be present and the ticket alive.

### A3. Snapshots are refused for ₽, ❤️, many common emoji and other scripts

**Where:** `crates/desktop/src/chats/shot/raster.rs:9-13` and `24-30`.

**Steps.** Right-click a message such as «Перевёл 500 ₽», «Спасибо ❤️» or «🤗» and choose «Снимок сообщения…».

**What happens.** The access check passes, then the snapshot closes with "Не удалось отрисовать снимок. Проверьте длину текста и доступность символов." The same message is drawn in the chat with a system font.

**Cause.** `Raster::new` copies only the configured fonts: `Fonts::new(Default::default(), definitions)`. The main window also gets system fonts, added with `with_font_providers` (egui 0.38.1, `context.rs:620`; the client enables `system_fonts` in `crates/desktop/Cargo.toml:17`). The snapshot never gets them. Every character must then pass `has_glyph`. U+FE0F, the invisible mark inside «❤️», is absent from every bundled font. epaint does not treat it as invisible, and it never asks a font provider for combining marks. So adding the providers alone does not fix «❤️».

**Checked in the bundled fonts.** Missing from all five: U+20BD ₽, U+FE0F, 🤗, 🥰, 🥺, skin tones, Hebrew, Arabic and Chinese characters. Of 90 emoji in the client's own picker (`chats/emoji/catalog.rs`), 8 cannot be snapshotted: 🤔 🙃 🤗 ✌️ ☀️ ❄️ ✈️ ❤️.

**What should happen.** Text visible in the chat can be snapshotted.

**Why nothing prevents it.** `docs/MESSAGE_SHOT_CORE.md` says missing glyphs fail the render. That rule is sound, but it is applied to a smaller font set than the chat uses. The test `shaped_russian_text_wraps_and_missing_glyphs_are_rejected` uses Russian letters and U+10FFFF only.

**Minimal fix.** Give `Raster` the same font providers as the context, and skip variation selectors (U+FE00-U+FE0F) in the `has_glyph` check.

**Test.** Rasterize every entry of the emoji catalogue plus "500 ₽". For ₽ use a test font provider, because headless tests have no system fonts.

### A4. A snapshot copy is lost without a message if the user switches window

**Where:** `crates/desktop/src/chats.rs:1737-1741`, `crates/desktop/src/chats/shot.rs:359-361` and `394-401`.

**Steps**
1. Open a snapshot and press «Копировать изображение».
2. Switch at once to another program and paste.

**What happens.** The button starts a new network check; the image reaches the clipboard only after the reply. Losing focus before that sets `m.shot = None`. The late reply finds no snapshot and returns silently. The clipboard still holds its previous content, and the user pastes that into another program, possibly into someone else's chat.

**What should happen.** Cancelling on focus loss is documented (`docs/MESSAGE_SHOT_CORE.md`, step 3) and can stay. The user must be told that nothing was copied.

**Why nothing prevents it.** `checked` shows a message only while the snapshot still exists. A successful copy has no confirmation either, so silence looks like success. The test `change_deletion_lost_focus_and_lock_revoke_the_ticket` confirms cancellation and does not look at a notice.

**Minimal fix.** When a snapshot in the state `Checking { copy: true }` or `Approved { copy: true }` is dropped for any reason other than «Отмена» or Esc, set the notice "Изображение не скопировано". Show "Изображение скопировано" on success.

**Test.** Press copy, run a frame with `focused: false`, expect no `CopyImage` command and a visible notice.

### A5. Failed saves show instructions for importing settings, and only after the download

**Where:** `crates/desktop/src/attachment.rs:241-250`, `crates/desktop/src/errors.rs:51-77`, `crates/migration/src/export.rs:99-118`, `crates/migration/src/paths.rs:232`, `crates/windows-shell/src/permissions.rs:109-111` and `219-229`.

**Steps (Windows).** Save a text attachment to an ordinary folder on a second drive, or to a USB stick.

**What happens.** The file is downloaded first. Then the save is refused, because the folder must grant access only to the user, SYSTEM and Administrators, and the volume must support such permissions. Default permissions of a second drive include "Authenticated Users" and "Users"; FAT and exFAT have none. The message is "Проверьте доступ к исходным файлам и права на личную папку Oblique." It speaks about source files and the Oblique folder, neither of which is involved. Nothing says that another folder would work.

Other results have the same problem: a folder removed meanwhile gives "Выберите папку tdata с extera.json…", a cancelled write gives "Перенос отменён до записи."

A name such as `Отчёт (1).txt` or `v1.2.txt` is also refused only after the download. That message is correct but late.

**What should happen.** The name and folder are checked right after the dialog, before any download, with text about saving this file.

**Why nothing prevents it.** `status` translates five error kinds itself and sends the rest to `errors::migration`. The strict folder rule is deliberate. No test looks at the text for `Permission`, `Missing`, `SourceChanged` or `Cancelled` on this path.

**Minimal fix.** Add a function for save errors, for example `Permission` → "В эту папку сохранить нельзя. Выберите папку в своём профиле, например «Документы»." Split the name and folder checks out of `publish_export` and run them on a worker before sending `Download`.

**Test.** For each error kind, assert that the notice does not mention `tdata`, a preset or an import. Assert that an unsuitable name produces no `Download` command.

## P3

### A6. The answer of the save dialog can be ignored without a message
`crates/desktop/src/attachment.rs:148-155`. On Windows the dialog has no parent window (81-88), so the chat stays usable while it is open. Open the dialog, switch to another chat, return to the dialog and press «Сохранить». The dialog closes, no file appears, no message is shown: `revoke_if_stale` has already dropped the request. The same happens if the message is edited meanwhile. If the chat changes while the file is being written, the outcome is also unknown to the user. During the download itself a message does appear, but only through the known scope defect; fixing that will make this case silent too. **Fix:** set a notice in `revoke_if_stale` for the stages `Choosing`, `Downloading` and `Saving`. **Test:** change `m.primary` in each stage and expect a notice.

### A7. Files from bots offer an action that can never work
`crates/telegram/src/documents.rs:123-238` and `333`. A plain `.txt` from a bot, without buttons, gets «Сохранить…». Choosing a destination always ends with "Telegram отклонил действие.", because `check_direct` refuses bots. The same applies to blocked and deleted users. `metadata` receives only the message and cannot see this. **Fix:** hide the action when the peer is known to be a bot, blocked or deleted, or explain the reason. **Test:** a bot peer with a valid document yields no action or a specific message.

### A8. After 2,048 files in one session every earlier file stops opening
`crates/telegram/src/documents.rs:256-258`. When the table of known files is full, `clear()` removes all entries, including those on screen. Clicking them gives "Сообщение изменилось или недоступно. Обновите чат.", although nothing changed. Reloading the history restores them. The tests do not fill the table. **Fix:** remove the oldest entries instead of all. **Test:** observe 2,049 documents and download the 2,048th.

### A9. Some valid UTF-8 text files are refused as "not UTF-8"
`crates/migration/src/attachment.rs:26-32` against `crates/telegram/src/documents.rs:48-50`. The worker accepts any UTF-8 without a zero byte. The save step then refuses control characters, for example the colour codes in a build log or a form feed. The user sees "Нужен текстовый файл UTF-8 до 256 КиБ.", which the file already is. **Fix:** a separate message, or keep these characters: the file is written as plain bytes. **Test:** `"\x1b[31mred"` gives a message that names control characters.

### A10. A preview timeout is reported as an unsupported format
`crates/desktop/src/attachment/preview.rs:158-160`, `177-178`, `203`. If the download waits over 45 s behind other requests, or decoding takes over 10 s, the window says that only static PNG and JPEG up to 256 KiB are supported. **Fix:** a separate state for the timeout with a retry button. **Test:** an old `started` value gives the timeout text.

### A11. Rotated JPEG photos are shown sideways or refused
`crates/desktop/src/attachment/preview.rs:91-101`. The EXIF orientation is never read, and `DynamicImage::from_decoder` does not apply it. If the sender's app wrote the size after rotation, the comparison on line 95 fails instead, with the "unsupported" text. The size limits make such files uncommon. **Fix:** read `decoder.orientation()`, accept swapped sides for quarter turns, then `apply_orientation`. **Test:** a small JPEG with orientation 6.

### A12. An enlarged image cannot be moved from the keyboard
`crates/desktop/src/attachment/preview.rs:63-66`. Zoom buttons work with Tab and Enter, but the picture reacts only to dragging (`Sense::drag()`). A keyboard user can enlarge the image and see only its centre. **Fix:** make the image focusable and move it with the arrow keys. **Test:** focus, press an arrow, expect a changed offset.

## Not confirmed

| Suspicion | What would settle it |
|---|---|
| **A `.part` file with the message text stays on some volumes.** If a volume reports group or other permission bits (FAT, exFAT, some network mounts), `read_file(…, true)` fails with `Permission` (`export.rs:145`, `paths.rs:166-172`). The clean-up runs the same check through `same_stage`, gets the same error, and `unwrap_or(false)` skips the removal (`export.rs:158-161`). The code path is certain; the permission bits macOS reports for such volumes are not. | One save to an exFAT stick on macOS. If confirmed, P2. |
| **macOS: names with «й» or «ё» are refused.** If the save dialog returns decomposed names, the combining mark fails `is_alphanumeric` (`migration/src/attachment.rs:12-18`). rfd passes the path through unchanged. | Save as `Мой файл.txt` on macOS. |
| **Windows: a Desktop or Documents folder moved to OneDrive is refused** as a link (`paths.rs`, `is_link`). | One save there. |
| **Every download could fail** if Telegram returns another storage type or a different `mtime` between ranges (`documents.rs:444-449`). The project itself lists live transfers as untested. | One real transfer of each kind. |
| **The window freezes while a snapshot is drawn.** Fonts are loaded again and up to 8 million pixels are drawn on the UI thread (`raster.rs:9-13`, `shot.rs:467`). | Time a snapshot of eight long messages in a release build. |
| **A clipboard error is only written to the log** (egui-winit `set_image`), so a failed copy looks successful. | Hold the clipboard open from another program on Windows and copy. |
| **An image preview closes when the window loses focus** (`attachment.rs:185`). It looks deliberate but is documented only for snapshots. | The owner's decision. |

## Checked and found correct

- **Memory:** a download is capped at 256 KiB with exact range lengths and a signature check. Decoding is capped at 2048 pixels per side, 2 megapixels and 16 MiB; animated PNG is refused. Only one preview exists at a time, and its texture is released with it. Decoding and file writing run outside the UI thread.
- **Paths:** the sender's file name is only displayed and never used as a path. Separators, control and direction characters, Windows reserved names, alternate streams, `tdata` and linked folders are refused. An existing file is never overwritten.
- **Late results:** the ticket, the document identity and the account scope stop results that arrive after switching account, locking, changing chat, editing or deletion. Locking and switching revoke the transfer before the profile is saved.
- **Protected content:** protected, expiring, spoiler, forwarded and paid messages get no file action, and access is checked again around every range. Streamer mode disables the click, the menu item and the preview, and hides the file list in the details panel.
- **Repeated clicks:** a second click on a text file does not open a second dialog.
- **Screen readers:** file bubbles, zoom buttons and the preview image have names.
- **Local audio player (`crates/media`):** the queue and state code were read and gave nothing beyond CR-P1 to CR-P6. The decoder and its interface were not re-audited, because it does not handle attachments.
