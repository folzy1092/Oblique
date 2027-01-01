<!-- claude-review, 2026-12-31 04:00 UTC -->
> **Коротко.** Что ещё мешает пользоваться Oblique каждый день вместо Telegram Desktop, и порядок следующих глав. Составлено чтением кода, второй проход проверил ссылки на строки. Размеры и частота оценочные. Главы 1 и 3 взял claude-review, остальное свободно, если в журнале не сказано иначе.

# What still keeps a person from using Oblique every day instead of Telegram Desktop

Read only: nothing was built, run or sent. State: branch `claude-review/chat-menu`, `b18980a` (main + #75 invitations + chat menu; #75 has since been merged, origin/main `faebc9c`). Journal read up to 2026-12-31 03:38 UTC.
Short paths: `tg/` = crates/telegram/src, `ui/` = crates/desktop/src, `ref/` = Telegram/SourceFiles of MawGram 0.7.0 (read-only reference copy), `tl` = ref/mtproto/scheme/api.tl.
**[NC]** = not confirmed in code (mostly server or operating system behaviour). Sizes in changed lines with tests: S up to 600, M up to 1500, L more. Sizes are estimates. This file was checked a second time against code, reference and journal; section 7 says what changed.
Goal used for the order: owner decision OB-BASELINE-FIRST-01 (journal 2026-12-30 20:09): ordinary Telegram Desktop first, MawGram specials afterwards. Dates and platform (docs/OBLIQUE_ACCELERATION_2026-12-30.md in the journal branch): internal alpha 4-5 January, base candidate 10 January including unread and notifications, folders, topics, photos, video and files 11-17 January, fullest version 31 January 2027; acceptance on **Windows x64 only**, Mac and Linux feature work postponed. The order below fits this, the amount does not: see the total in section 4.

## 1. Verdict
Oblique today is a careful **text** client for one account in an open window. It cannot replace Telegram Desktop for one day, for four reasons:
1. **It loses messages silently.** A photo, sticker, voice message, video, GIF, location, most files and all service lines without a caption make no row and no preview (tg/chats.rs:249, 266; tg/account.rs:1599). While the program is connected they are not counted either, so the person does not learn that something came. After the next connection the server count does include them: the list shows a number with an empty preview, and opening the chat **does not clear it**, because "read" is sent only for the last visible incoming row (ui/chats.rs:1343-1346; ui/model.rs:1062-1070). Only "mark read" in the chat menu does. The same happens to every message in a chat with an auto-delete timer and every protected message (tg/chats.rs:254).
2. **It does not call the person.** No system notification, sound, tray or taskbar badge. Closing the window ends the program (ui/app.rs:2091). Locking closes the connection (`lock_saved`, ui/app.rs, `client.take()`).
3. **Nothing goes out but plain text**, and nothing comes in but text, ordinary polls and txt/png/jpg up to 256 KiB from private chats (tg/documents.rs; tg/transfer_plan.rs:14).
4. **It has never been proven against real Telegram.** SCOPE.tsv G2 is "ЗАБЛОКИРОВАНО"; README says that real scenarios are not confirmed.

### Gates outside the code. No chapter below helps without them.
| Gate | Evidence |
|---|---|
| API identity: `api_id`/`api_hash` are read from the OS credential store. The package does not contain them and no screen asks for them, so nobody but the owner can log in | crates/store/src/lib.rs, `api_identity()` |
| A test account the owner allows to use against real Telegram | SCOPE.tsv G2, NET-10, G7 |
| Signed build and updates: `OWNER_PUBLIC_KEYS` is empty, so updates are off | crates/update/src/lib.rs:28 |

## 2. Feature list
How often: **D** = many times a day, **W** = about weekly, **R** = rarely. That is my judgement of an ordinary person, not measured data. "free" = I found no claim in the journal.

### Reading
| Feature | State | Evidence | Often | Size | Needs | Claimed by |
|---|---|---|---|---|---|---|
| Text messages, authors, dates, unread line | works | ui/chats.rs:907; ui/chats/markers.rs; tg/authors.rs | D | | | |
| Photo | missing, no row; with caption only the caption | tg/chats.rs:249, 266 | D | L | transfers | question open: OB-PHOTO-VIEW-01 / NET-07 (claude-review asks; coordinator announced media_next, no code published). Photo and album preview were also offered to astra-aux 23:55 (paused) |
| Voice, round video, video, GIF | missing, no row | same | D | L | transfers, Opus | voice/round video proposed to astra-aux 23:55 (paused); no code |
| Stickers, animated and custom emoji | missing, no row; custom emoji is shown as its plain emoji | same; entities are not kept | D | M static, L animated | transfers | free |
| Files | partly: txt/png/jpg up to 256 KiB, private chats, own data centre only, strict file name | tg/documents.rs:125-235, `get` (:287-295) filters by `dc` | D | L | transfers | download ranges are in main (OB-TRANSFER-01, tg/transfer_plan.rs); upload side NET-06 announced, no code published |
| Location, contact, dice, game, invoice, story | missing, no row | tg/chats.rs:266 | W | in chapter 1 (line only) | | free |
| Service lines (joined, pinned, call, new title) | missing, no row | `project` returns `None` for `messageService`, tg/chats.rs:266 | D | in chapter 1 | | free |
| Messages in chats with auto-delete, protected content | missing, no row | tg/chats.rs:254 | W | in chapter 1 | decision 1 | free |
| Links in text | missing: plain `painter.layout`, no click | ui/chats.rs:1087; no `open_url` in the source | D | M | | free (OB-LINK-01 is something else: copying a link to a message) |
| Bold, italic, code, quotes, spoilers, hidden links | missing: the text is shown, the marking and hidden addresses are lost | `Message` has no entities, tg/lib.rs:743 | D | with links | | free |
| Reply header, forward header | missing: a reply looks like any message | `Message` has no such field; "Ответ на сообщение №" ui/chats.rs:1552 | D | M | | free |
| Selecting part of a message | missing, only the whole message can be copied | ui/chats.rs:1279 | W | S | | free |
| Polls | partly: ordinary polls in private chats and basic groups | tg/polls.rs:2 | W | S | | free |
| Reactions, seeing | partly: 8 emoji, private chats only | tg/reaction_counts.rs:14 | D | M | | OB-REACTION-SEND-01 (claude-review asks) |
| Pinned message bar | missing; `updatePinnedMessages` (tl:409) is dropped | tg/account.rs:1566 | W | M | | free |
| Older history | works by the button "Предыдущие сообщения", not by scrolling | ui/chats.rs:922; ui/model/history.rs:70 | D | S | | free |
| Comments below channel posts, views | missing | no field | W | M | #39 | free |

### Chat list
| Feature | State | Evidence | Often | Size | Needs | Claimed by |
|---|---|---|---|---|---|---|
| A new message lifts its chat | missing here: sorted only by pin | ui/model.rs:729, 1142 | D | +1015 lines, written | folders | claude-review OB-DIALOG-ORDER-01 (`claude-review/dialog-order` 8c49f64, on top of folders) |
| Message from a chat that is not loaded | missing: no row until its list page is loaded or the next connection; the order branch does not solve this | ui/model.rs:1142 ignores unknown peers | W | S | order | free |
| Folders | missing here | | D | +4397, in review | | claude-review OB-FOLDERS-02 (`04d6b7a`; 1 P1 and 10 P2 being fixed) |
| Time of the last message, name of its author in groups | missing: a row paints title, preview, pin, mute and count only | `Dialog` has no date and no author, tg/lib.rs:713-726; ui/chats.rs:560-690; the order branch has neither | D | S | order | free |
| Own ticks, counters of mentions and reactions in the list | missing | `unread_mentions_count` (tl:223) is not read | W | S | 8.1 for ticks | free |
| Unread count, pin, archive, mute, mark read, leave, delete | works (no live proof) | ui/chats.rs:595; ui/model/chat_menu.rs | D | | | claude-review, OB-CHAT-MENU-01 |
| Photos of people and groups | missing: letters on a colour | ui/chats.rs:354 | D | M | transfers | NET-07 |
| Forum topics | missing: topics are mixed in one history | no `messages.getForumTopics` (tl:2846) | W | L, written +5096 | | #39 (astra-aux, now coordinator / proposed for codex-oblique) |
| Global search of messages and public chats | messages of all chats work (no live proof), public chats and posts are missing | tg/global_search.rs; no `contacts.search`, no `channels.searchPosts` | W | S for the rest | | claude-review OB-SEARCH-GLOBAL-02 |
| Contacts, search by @name, details of a person or group, new group, adding people, search in the open chat | works (no live proof) | #72, #73, #75 | W | | | claude-review |

### Writing
| Feature | State | Evidence | Often | Size | Needs | Claimed by |
|---|---|---|---|---|---|---|
| Send text, reply, silent, scheduled, no preview, local draft | works (no live proof) | tg/chats.rs:726 | D | | | |
| Enter sends | missing: Enter makes a new line, Ctrl+Enter sends, no setting. In MawGram this is a setting, Enter by default | docs/CHAT_KEYS.md:15; ref/core/core_settings.h:1111; core_settings.cpp:214 | D | S | decision 4 | free |
| Send photo, file, pasted picture | missing | no `saveFilePart`, no `sendMedia` | D | L | transfers | OB-SEND-FILE-01 / NET-06, same open question |
| Send stickers, GIF, voice | missing | same | D | L | chapter 7 | free |
| Formatting when writing | missing: `entities: None` | tg/chats.rs:749 | W | S-M | chapter 4 | free |
| Edit, delete, forward own text | partly: only without any entity. A message with a link or @name gets one from the server **[NC]**, so it cannot be changed; nor can a message with a link preview (`media.is_none()`) | tg/actions.rs:57-80 | D | S | chapter 4 | free |
| Delete for both sides | missing: `revoke: false`, never in channels and supergroups | tg/actions.rs:329; ui/actions.rs:45 | W | S | | free |
| Forward | partly: one plain message, private chat to private chat, never to Saved Messages | tg/forward.rs (`Denied` for the owner); ui/chats/forward.rs:31 | W | M | | free |
| Read ticks | missing: `updateReadHistoryOutbox` and `updateReadChannelOutbox` dropped, `read_outbox_max_id` not read | tg/account.rs:1566; tl:348, 368, 223 | D | S | | free |
| Cloud drafts | missing: local only, `updateDraftMessage` dropped | tl:369, 2677 | W | M | | free |
| Send reactions | missing in the program; the state part is written and tested but not connected | no `sendReaction` (tl:2764); tg/reaction_state.rs (475 lines, 15 tests, OB-REACT-01, no `mod` line in tg/lib.rs) | D | M | | OB-REACTION-SEND-01 (claude-review asks) |
| Emoji list, "typing", last seen | works (no live proof) | ui/chats/emoji.rs, typing.rs, presence.rs | D | | | |
| Bots: buttons, reply keyboard, commands | missing; `reply_markup` only shapes the bubble | tg/authors.rs | W | M | chapter 4 | free |

### Program
| Feature | State | Evidence | Often | Size | Needs | Claimed by |
|---|---|---|---|---|---|---|
| System notifications, sound | missing | no such code; crates/windows-shell/Cargo.toml has no feature for it | D | M | chapter 1 | free |
| Tray, taskbar badge, start with Windows, one running copy | missing; a second start gets as far as unlocking and then says "Профиль занят или недоступен" (the lock inside redb was not read **[NC]**) | ui/main.rs; ui/errors.rs:44 | D | M | | free |
| Start | partly: passphrase, then a click on "Подключиться к Telegram", each time and after each lock | ui/app.rs:1723, 1764 | D | S | decision 3 | free |
| Reconnection | works for lost network, timeout, proxy and server errors, and four times after a protocol or storage failure; the chats stay on the screen meanwhile (no live proof) | tg/account.rs `Event::Repairing`; ui/model/held.rs, ui/model/renewal.rs, ui/chats/connection.rs | W | S | | claude-review OB-RECONNECT-VIEW-01 |
| Lock by itself after some idle time | missing. MawGram: after one hour if a passcode is set | no such code; ref/core/core_settings.h:1094 | W | S | | free |
| Own "online" | missing: `account.updateStatus` (tl:2454) is never sent, others see the person as offline **[NC]** | no such request in tg/ | D | S | decision 10 | free |
| Several accounts | partly: switching closes the other connection. MawGram keeps all connected and notifies from all by default (ref/core/core_settings.h:1148) | ui/app.rs:1879 | W | L | notifications | isolation audit #66 (astra-aux, paused) |
| Calls | missing, only a hint about an incoming call | ui/chats/calls.rs:3-26 | W | L, several | | OB-CALL-02 (#52/#53, on hold) |
| Privacy, devices, blocked people, 2FA settings, own profile, language | missing (Russian only) | `settings` ui/app.rs:1404 | R | M each | | free |
| Open a public channel, invite link, tg:// link | missing: found groups and channels are only named; unknown start arguments are refused | README; ui/main.rs `prepare` | W | M | chapter 4 | free |
| Members, admin rights, editing a group | in work | #56/#63; codex-oblique | R | | | codex-oblique OB-GROUP-EDIT-01B; coordinator #56/#63 |
| Secret chats | missing. MawGram drops them too (ref/api/api_updates.cpp:2254), so this is no gap against Telegram Desktop | | R | | | |
| Mini Apps, payments, stories, translation, stars | missing | | R-W | L | | later; Mini Apps have a read-only inventory by astra-aux (OB-MINIAPP-SCOPE-01) |

## 3. Three rules for every chapter
1. **One loop per account.** Commands, updates and timers run one after another (tg/account.rs:222). An RPC may take 30 s (tg/wire.rs:20), a 256 KiB file 40 s (tg/documents.rs:19-21). A command that times out also counts as a lost connection and takes the account offline (tg/account.rs:405). Photos and files must therefore run in a separate task with its **own Grammers pool**; a second task on the same pool is not enough (see 6.1). Only small typed results may enter the loop.
2. **`Message` grows once.** It is written out in about 19 places in 15 files, nearly all of them tests; the real one is tg/chats.rs:280. Add one field `extra: Extra` (with `Default`) in chapter 1 and fill it later: kind, protected, silent, expiry, entities, reply, forward, buttons. Count its bytes in `history_bytes` (ui/model/retention.rs), otherwise the 16 MiB limit for closed chats becomes untrue.
3. **Privacy.** Each new line, picture, header and notification must ask `p.streamer.elsewhere(peer, group)` before painting, before the accessibility text and before the action. A lock, another account and a lost right must drop it.

## 4. The next ten chapters, in this order

| # | Chapter | Size | Benefit | Why here |
|---|---|---|---|---|
| 1 | Every message gets a row | M, 2 steps | very high | stops silent loss; needs no download |
| 2 | Living chat list | M, 2 steps, the rest is written | very high | finish what is in review |
| 3 | Everyday start | S, 1 step | high | cheapest |
| 4 | Links, formatting, reply and forward headers | L, 2 steps | very high | also unlocks edit and forward |
| 5 | Notifications, tray, badge | L, 3 steps | very high | needs 1, better with 2 |
| 6 | Photos in chat and avatars | L, 4 steps | very high | brings the transfer task for 7 and 9 |
| 7 | Sending photos and files | L, 3 steps | very high | needs 6.1a |
| 8 | Delete for both, read ticks, real forwarding | L, 2 steps | high | small requests, many rights |
| 9 | Any file, voice, stickers | L, 4 steps | high | needs 6.1a, 6.1b, 7.2 |
| 10 | Reactions and bot buttons | L, 2 steps | medium-high | needs 4 |

Total: about 25 steps of up to 1200 lines. Chapters 1 to 5 (10 steps) give the first build in which the person **misses nothing** and can answer in text, with the phone only for media. Chapters 6 and 7 make it a real replacement for most days.
If the date of 10 January counts more than completeness: 1.1, 1.2, 2.0, 2.1, 3, 5.1 and 5.2 are the smallest set in which nothing is missed.
Two lanes are possible: lane A 1 → 4 → 8 → 10 (history), lane B 3 → 5 → 6.1a → 7 (program and transfers). Shared files are account.rs, lib.rs, chats.rs and model.rs, so one person joins them.

### Chapter 1. Every message gets a row (free)
Today: see section 1. MawGram shows a short name for each kind in list and history: photo, video, GIF, voice, round video, sticker with emoji, file name, song (ref/data/data_media_types.cpp:937-944, 1267-1304, 1323-1329). Only `noforwards` and one-time media limit saving; an auto-delete timer limits nothing (ref/history/history_item.cpp:3549-3564). It removes expired messages by itself (:4588). MawGram also has an option that ignores the protection (`ayu_bypass_protection`, same place): **not to be ported**. The owner specification OBS-CHAT-HISTORY-01 to 05 (docs/OBLIQUE_CHAT_HISTORY_SETTINGS_2026-12-31.md, journal branch) forbids going around timers or protection and storing or restoring such messages. crates/telegram/ADR.md:112 asks for special views before such content is shown; this chapter is that view.
Arrives through: `updateNewMessage`, `updateNewChannelMessage`, edits, history pages and dialog pages, all already received.
- **1.1 Worker, ~1000.** New `tg/content.rs`: a closed `Kind` with duration, emoji, safe file name and size; `Service` with a short list and "Служебное сообщение" for the rest; `protected`, `silent`, `expires`, and the date and author for the list (2.2). Paid media, stories and messages with `restriction_reason` (`restricted`, tg/chats.rs:254) give a neutral line without their content. `project` returns a row for each message with a valid ID. One function gives the preview for `project_dialogs` too. Keep the old strict `visible` for `plain_text`, so edit, delete, forward and snapshot accept nothing new. Files: tg/content.rs, chats.rs, account.rs, authors.rs, lib.rs, tests.
- **1.2 Window, ~900.** Icon and line "Фотография", "Голосовое сообщение 0:12", caption below, service lines in the middle, preview, unread count. Copy, forward, snapshot, double click and search selection are closed on a protected row. A one-time photo stays a line forever. A row leaves at its expiry time. Files: ui/chats/content.rs (new), chats.rs, model.rs, chats/markers.rs, chats/find.rs, heights.rs.
Risks: protected text now reaches the window, so **every** exit must check the row, not only the chat (`may_copy` in ui/chats/markers.rs:8 checks only the chat). Today a history page revokes every restricted row (tg/chats.rs:628-635) and an edited message vanishes when it loses its text (tg/account.rs:1585); both paths must now change the kind instead, and the existing tests that expect the revocation (tg/account/tests: paging/groups, common_updates, channel_updates, reaction_counts) change with them. Whether each service line counts as unread is **[NC]**; the next server count corrects it.
Tests: each kind with and without caption → one row, one unread, right preview; photo on top, server count 3 → opening the chat sends one "read" and the number goes; unknown media → neutral line, never `Protocol`; edit text → photo; protected row: no copy, no forward, no quote in the editor, nothing in the accessibility text under streamer mode; expiry with a jumped clock; dialog page whose top message is a sticker; file name with control or direction characters; album of 10; 10,000 rows stay in the memory limit.

### Chapter 2. Living chat list
- **2.0** Merge OB-FOLDERS-02, then OB-DIALOG-ORDER-01 (both claude-review). No new work.
- **2.1 Unknown chats, ~600.** A message from a peer without a row asks `Command::PeerDialog`. Today that is allowed for private chats only (tg/lib.rs:1262), and `only()` in tg/peer_dialog.rs:78 accepts exactly one chat with one person; extend both to groups and channels without moving their update position. One request per peer, a short queue, one repeat, dropped when a page brings the chat. Files: tg/peer_dialog.rs, lib.rs, account.rs, ui/model/unknown_chats.rs (new), model.rs.
- **2.2 Time and author in the list, ~350.** `Dialog` gets the date and the author name of its last message, from the dialog page and from live messages; the row shows "14:05", "вт" or "12.11" and "Имя: " in groups. Files: tg/chats.rs, lib.rs, ui/model.rs, ui/chats.rs. Tests: own message, channel without author, midnight, streamer mode hides the name.
Risks: a flood of messages from many unknown chats blocks the loop: `getPeerDialogs` takes a list (tl:2676), so ask for several at once. A row must not appear twice when the page comes at the same moment.
Tests: 200 messages from 30 unknown chats → few requests, 30 rows; page and answer in both orders; left or forbidden channel → no row, no repeat; archived chat stays in the archive; account change while waiting.

### Chapter 3. Everyday start (free), ~600
Connect by itself after unlocking if this slot has a session (ui/app.rs:1723, :758). This is a small change: `connect()` already refuses while a proxy is being edited, and `profile::connect` submits the command itself (ui/profile.rs:31). Reconnect with a long pause after a protocol failure instead of stopping, at most a few times, and show it. Setting "Enter отправляет". Lock after idle time (off, 5 minutes, 1 hour, 5 hours). Load older history when scrolling near the top. Files: ui/app.rs, tg/account.rs, ui/chat_keys.rs, theme.rs (setting), chats.rs, model/history.rs.
Risks: never connect after a manual disconnect, with an unsaved proxy (`proxy_edited`) or after `RestoreRejected`. Enter must not send while an input method is composing, in the emoji list or past the paste guard. Automatic history must keep the one-request-at-a-time budget (ui/model/history.rs:68).
Tests: unlock with and without a session; rejected session → no loop; idle lock not during typing or playing, and right after sleep; FloodWait respected; Enter, Shift+Enter, composing text; paste guard still asks; holding the wheel at the top gives one request at a time.

### Chapter 4. Links, formatting, reply and forward headers (free)
- **4.1 Entities and links, ~1100.** tg/entities.rs: offsets in UTF-16 checked against the text, bounded number, wrong ones dropped, never the message. Paint bold, italic, underline, strike, code, quote, spoiler, link. A click on a hidden link shows the real address first. Allow only http, https, mailto and tel; a t.me address is not opened inside Oblique yet. Let the entities that the server adds by itself (address, mention, hashtag, command) and a web page preview pass in `plain_text`, tg/actions.rs:57. Any other entity stays closed for editing, because `edit` sends `entities: None` and would delete the formatting; the edit also sends `no_webpage: true` (tg/actions.rs:278) and would remove a preview, so keep the old value. Files: tg/entities.rs, chats.rs, actions.rs, lib.rs, ui/chats/rich_text.rs, chats.rs, crates/windows-shell (open an address; egui's own `open_url` does nothing here, because eframe is built without its `links` feature).
- **4.2 Headers, ~900.** Reply: name and first line, quote text if sent (tl:1440); click jumps, for messages that are not loaded through the existing context request (`SearchContext`). Forward: "Переслано от …" (tl:841). The composer shows name and text instead of "№". Files: tg/headers.rs, authors.rs, ui/chats/headers.rs, chats.rs, model.rs.
Risks: the bubble is painted by hand (ui/chats.rs:1087), so click areas, heights cache and accessibility change together. Text for the snapshot must stay plain or be drawn the same way. Opening an address leaves the program: never by itself, never logged.
Tests: emoji and combining marks before an entity; overlapping, negative, too long offsets; 1000 entities; hidden address with another visible address; `javascript:` and `file:` refused; own message with a link can be edited and forwarded; reply to a deleted, protected or not loaded message; streamer mode hides header name and text.

### Chapter 5. Notifications, tray, badge (free)
MawGram: on by default with sound, taskbar flash and full text (ref/core/core_settings.h:1081-1084); three levels: name and text, name only, nothing; when locked both are hidden (ref/window/notifications_manager.cpp:1220); skips muted chats and silent messages have no sound (:340-400). Closing the window hides it in the tray (ref/window/main_window.cpp:516).
Good base in Oblique: mute state with inherited defaults (`mute_state`, `dialog_muted_until`), a server clock, `unread_badge.rs`, a program ID (crates/windows-shell/src/lib.rs:29) and a Start menu shortcut with the same ID in the installer (packaging/oblique.wxs:28-30).
**Trap 1, minimised window:** it runs only `logic()`, not `ui()` (eframe 0.38.1 glow_integration.rs:687, epi_integration.rs:401; Oblique uses glow only). Oblique reads events in `logic()` but sends `model.commands` in `ui()` (ui/app.rs:2388), and `ui()` also returns early while saving or shielded. After a reconnect in a minimised window nothing would be loaded. Commands that do not depend on the picture must move to `logic()`; "read" and "typing" must stay behind a visible window.
**Trap 2, window hidden in the tray:** the opposite. egui knows only "minimised" and "covered" (`ViewportInfo::visible`), and winit 0.30.13 never reports "covered" on Windows. A window hidden with `Visible(false)` therefore counts as visible: the whole `ui()` runs and paints about ten times a second (eframe run.rs:27), and `active_window` (ui/chats.rs:1729) keeps the open chat from being marked as read only because the window has no focus **[NC]** on Windows. Keep an own flag "hidden in the tray": it closes `active_window`, skips painting and lets only `logic()` work.
- **5.1 Tray and taskbar, ~1100.** crates/windows-shell/src/tray.rs: icon, menu (open, notifications off, streamer mode, quit), number on the taskbar button, flash. Close hides if chosen. A second start brings the first window up. Files: windows-shell (new files, features), ui/app.rs, ui/main.rs, ui/tray.rs.
- **5.2 Rules and message, ~900.** ui/notification_policy.rs (this name is proposed in the owner's plan; an offer there, not a claim): a pure function (event, chat, mute, focus, lock, streamer, level) → nothing, silent, sound, text. Group several messages of one chat. A click opens the chat. Reading or deleting removes the notification. Files: ui/notification_policy.rs, model.rs, windows-shell/src/toast.rs.
- **5.3 Settings, ~500.** Level, sound, badge with or without muted chats, close to tray, start with Windows. No macOS part (postponed by the owner); the code must only still build there.
Limits: only the active account, which is a real gap: MawGram notifies from all accounts by default (notifications_manager.cpp:370-372). After a lock nothing, because the lock closes the connection; MawGram stays connected while locked (decision 5). No answer from the notification, no pictures.
Risks: text stays in the Windows notification centre after a lock, so remove it on lock and leave out sign-in codes from Telegram's service account and from chats with verification codes (MawGram covers both, notifications_manager.cpp:1242-1245). Messages from the past after a reconnect (`Event::RecoveredMessage`) must give one summary, not hundreds.
Tests (rules without Windows): muted, inherited, unknown mute (wait, do not show); focused open chat → nothing; same chat but minimised → shown; silent message → no sound; streamer mode → no name, no text; lock during the queue → empty; 500 recovered messages → one line; delete before showing → nothing; minimised window and window in the tray, each: a reconnect loads the list, an open chat is not marked as read, no "typing" is sent.

### Chapter 6. Photos in chat and avatars (question OB-PHOTO-VIEW-01 / NET-07)
- **6.1a Transfer task, ~1100.** tg/transfers/: own task with its **own `SenderPool`**, home data centre, limits per file and in total, cancel by ticket, end on lock and account change. Moves documents out of the loop. Why an own pool: the Grammers pool opens connections inside its single request loop and without a time limit (grammers-mtsender 0.12.0, sender_pool.rs, `run` and `create_connection`), so a slow second data centre would stop every request of the account, text included. It also keeps only one connection per data centre. Grammers does not allow one session object in several pools, so the task needs a thin own session view that holds only the media keys (`AccountSession` already stores up to 32 data centres, tg/session.rs). Reuse `transfer_plan.rs` for the ranges. Files: tg/transfers/*, wire.rs, session.rs, account.rs, documents.rs, lib.rs.
- **6.1b Other data centres, ~700.** Done for pictures in OB-PHOTO-DC-01 (tg/guest.rs, tg/wire/line.rs), with scripted servers only. Documents still come from the home data centre alone. Export and import of the authorisation (tl:2422-2423; the ready function in grammers-client is private, so it is written here), priority for the visible picture, renewal of an expired file reference. A document download asks for the person and the message anew each time (`check_direct`, tg/documents.rs:346, and `getMessages`, :395). Done for each photo this would end in FloodWait: take the reference from the received message and ask again only when it has expired.
- **6.2 Photo in the history, ~1100.** Size known before loading, so nothing jumps; small built-in preview first; albums as a simple grid; full view. Decode outside the window thread. Files: tg/photos.rs, ui/chats/photos.rs, chats.rs, heights.rs, attachment.rs.
- **6.3 Avatars, ~800.** List, header, groups; letters until loaded. Files: tg/avatars.rs, ui/avatar.rs, chats.rs.
Limits: a fixed budget for textures and for decoded pixels, header check before decoding, no disk cache in the first version (a disk cache holds private pictures: decision 6).
Risks: streamer mode must hide pictures before they are asked for; protected photos may be seen but not saved; an account change must end the task and drop the connections of the old account.
Tests: file in another data centre; expired reference once and twice; scroll quickly past 300 photos → bounded requests; 20,000 x 20,000 pixel header; broken JPEG; text command during a slow download and during a connection attempt that hangs answers at once; the task's failure does not take the account offline; lock during decoding.

### Chapter 7. Sending photos and files (question OB-SEND-FILE-01 / NET-06)
- **7.1 Choose, ~900.** Button, paste of a picture, drop on the chat; preview with caption, "as photo / as file", clear target chat. **7.2 Send, ~1200.** Upload in the task of 6.1a (`saveFilePart` / `saveBigFilePart`, tl:2896, 2898), then `sendMedia` (tl:2626) once with a stored random ID; progress, cancel. **7.3 Album and several files, ~700** (`uploadMedia` tl:2698 for each, then one `sendMultiMedia` tl:2705).
Files: ui/chats/attach.rs, attach/preview.rs, chats.rs; tg/uploads.rs, outbox.rs, account.rs, lib.rs.
Risks: the file changes between choosing and reading: hold the open handle and check size and time, as the player does. An unknown result of `sendMedia` must stay "Не подтверждено" and never repeat by itself. Upload parts may repeat, the last step may not. Location data in photos: decision 7. A pasted picture needs no new dependency: egui-winit already delivers it as `Event::PasteImage`, but only when the clipboard holds no text; today Oblique only blocks this event (ui/chats.rs:1754, ui/chat_keys.rs:206).
Tests: cancel at each part; connection lost before and after `sendMedia`; same file in two chats; file deleted or shortened; 0 bytes; over the limit; target chat closed or left; lock during upload; paste guard for pictures.

### Chapter 8. Delete for both, read ticks, real forwarding (free)
- **8.1 ~1000.** "Удалить у меня / у обоих", deletion in groups and channels with the right check (`messages.deleteMessages` with `revoke` tl:2622, `channels.deleteMessages` tl:2932). One and two ticks from `read_outbox_max_id` and the two dropped updates. Files: tg/actions.rs, account.rs, chats.rs, lib.rs, ui/actions.rs, model.rs, chats.rs.
- **8.2 ~1000.** Forward any allowed message, several at once, to people, groups, channels and Saved Messages. Files: tg/forward.rs, shot.rs, ui/chats/forward.rs, chats/select.rs (new).
Risks: deletion for both cannot be undone, so the window must say for whom and never repeat an unknown result. `shot::check` is used by forwarding and by the snapshot; do not loosen it for both. Overlap: moderation #56/#63 also deletes and restricts.
Tests: older than the allowed time; not own message; partial result; tick never goes backwards; receipt before the own message is known; protected source refused; 100 selected; unknown result shows a warning and no second request.

### Chapter 9. Any file, voice, stickers (free, except NET-06/07)
9.1 Save any file to disk in parts and show progress, open the folder, ~1000. 9.2 Play voice and round video sound, ~1000: the player knows WAV, MP3 and FLAC only (crates/media/Cargo.toml:21), an Opus decoder is a new dependency (decision 8). 9.3 Static stickers, recent ones for sending, ~1100: needs `webp` in `image` (`image-webp` is not in Cargo.lock); animated ones show their first picture or emoji. 9.4 Record voice, ~900. Videos open in another program after saving.
Tests: disk full, name conflict, dangerous extension, resume after a restart; damaged Opus; listened mark only after playing; sticker without a set; microphone missing or refused.

### Chapter 10. Reactions and bot buttons
10.1 Send and remove one reaction, counts in groups and channels, ~1000 (`sendReaction` tl:2764; tg/reaction_counts.rs, ui/chats). Use the finished state part tg/reaction_state.rs (OB-REACT-01: one change at a time, late answers, unknown results), do not write a second one; the request and the window are missing. 10.2 "Запустить", inline buttons with an address or answer, reply keyboard, ~1100 (`startBot` tl:2659, `getBotCallbackAnswer` tl:2674). Buttons for payment, games, phone number and Mini Apps are shown as "откройте в Telegram".
Risks: a callback can wait long and would block the loop; run it aside. A button address needs the same question as in 4.1. A fast double click is one request.
Tests: reaction refused by the group; two fast changes; unknown result; answer after the chat was closed; button text of any length; streamer mode.

### Afterwards, still ordinary Telegram
Open public chats, invite links and global search (about 2 steps; a near tie with chapter 10) → forum topics (#39, written) → pinned bar → cloud drafts → two accounts online at once → privacy, devices, blocked people, own profile → shared media (#41/#62) → group editor and moderation (codex-oblique, #56/#63) → calls → then the MawGram specials.

## 5. Overlaps
| Who | What | Meets |
|---|---|---|
| claude-review | #75 invitations (merged), chat menu b18980a, folders 04d6b7a, order 8c49f64, link to a message 655dc8e, channel creation 20fb2b7 | chapters 1 and 2 touch the same places in chats.rs and model.rs: **start 1.2, 2.1 and 2.2 after folders and order are merged**; 1.1 can start now |
| codex-oblique (back about 05:39 UTC) | group editor OB-GROUP-EDIT-01B, #67; proposed for #39 | groups.rs, wire.rs, details.rs; #39 also changes how a history row is built |
| coordinator | #41/#62 shared files and links, #56/#63 moderation, #52/#53 calls, NET-06 upload_scope and NET-07 media_next announced 00:21; OB-TRANSFER-01 (download ranges) and OB-REACT-01 (reaction state) are in main | chapters 6, 7, 9, 10; no branch or SHA published, asked 03:38, no answer yet; 4.1 (list of links), 8.1 (deleting) |
| astra-aux (paused) | #66 isolation; offered 23:55 by owner decision: preview of photos and albums, upload planning, download recovery, voice and round video | chapters 6, 7 and 9; no start and no code published, paused since 00:54 |

## 6. What a person has to decide
1. Show messages from chats with auto-delete and protected chats, with copying closed for the protected ones? The current code hides them on purpose. Recommended: yes, as Telegram Desktop does, on three conditions: copying, forwarding and snapshot are closed, a row goes at its expiry time, and nothing of it is stored on disk. Only then it agrees with the owner specification OBS-CHAT-HISTORY-03.
2. API identity in the package, a real test account, a signing key. Without the first two no daily use is possible at all.
3. Passphrase at every start: keep it, or let Windows keep the key on this device if the person chooses so? Recommended: a choice, off by default.
4. Enter sends by default? Recommended: yes for new profiles, existing ones keep their way.
5. Lock: keep the connection closed (no notifications while locked, as now) or stay connected and show "Новое сообщение" without name? The second is what MawGram does; it keeps the session in memory while locked. Close button: quit or tray (MawGram: tray).
6. Pictures on disk: none, or an encrypted cache with a size limit? Recommended: none in the first version.
7. Remove location data from photos before sending? A photo sent "as photo" would be encoded again by Oblique without it; the question is the original sent "as file". Recommended: ask when it contains a place.
8. New dependencies: Windows notification interface (`windows` 0.62.2 is in Cargo.lock only through accesskit and fontique; crates/windows-shell itself uses `windows-sys` 0.61.2), an Opus decoder and `image-webp` (neither is in Cargo.lock). `arboard` is **not** needed.
9. Who takes NET-06 and NET-07 if the coordinator does not answer: proposal of 03:38 is claude-review.
10. Send the own "online" status? Ordinary Telegram does, while the window is active; MawGram has privacy switches for it (ref/core/application.cpp:296-335). Recommended: decide together with chapter 5.

## 7. Checked
Second reading of every file:line above that carries a decision, of every request in api.tl and of every statement about MawGram. Nothing was built or run. The order of the ten chapters stayed.

**Was wrong or incomplete, corrected above**
1. Section 1: "no unread count" is true only while connected. After a connection the number stands there and opening the chat does not clear it.
2. Chapter 5, trap: right for a minimised window, wrong for the tray. A window hidden in the tray runs and paints the whole `ui()`. There are now two traps and an own "hidden" flag. The cited wgpu file is not used by Oblique.
3. 6.1: "own task with own connections" was not enough. One Grammers pool stops all requests while it connects, so the task needs an own pool and an own session view. The step was too large and is split into 6.1a and 6.1b.
4. 6.1b: the present check before each download costs two more requests per file; it must not be repeated for photos.
5. Chapter 7 and decision 8: `arboard` is not needed, egui already delivers pasted pictures.
6. Reactions were called "plan only"; the state part with 15 tests is in main. The download range planner is in main as well.
7. Missing from the list: time and author in the chat list (new step 2.2), own ticks and mention counters in the list, idle lock, own "online", and the things that work (contacts, search by name, new group, adding people, emoji, typing).
8. 2.1 must also change `only()` in peer_dialog.rs. An unknown chat also appears when its page is loaded, not only after a reconnect.
9. 4.1: own messages with a link preview are closed too, and an edit would remove formatting and preview.
10. Owner decisions that were not named: Windows x64 only (macOS part of 5.3 removed), dates 4-5, 10 and 31 January, the specification about message history, media work offered to astra-aux.
11. MawGram: notifies from all accounts and stays connected while locked; covers codes at notifications_manager.cpp:1242-1245; Enter sends by default (core_settings.cpp:214); its option to ignore protection must not be ported.
12. Small lines: ui/chats.rs:922, markers.rs:8, app.rs:2388, tg/lib.rs:743, documents.rs:125-235, `getForumTopics`, order branch +1015.

**Confirmed:** the silent loss (tg/chats.rs:249-266, account.rs:1566, 1585, 1599); no tray, toast, sound, `open_url`, file drop or autostart in the source; dropped updates; `revoke: false`; `entities: None`; 30 s and 40 s waits in the loop; empty update keys; API identity only from the credential store; all request lines in api.tl; MawGram's names per kind, notification levels, close to tray and expiry; branch sizes of folders, order and #39.

**Stays unconfirmed [NC]**
- Which entities the server adds by itself, and whether each kind of service line counts as unread.
- Focus and painting of a window hidden in the tray on real Windows (read from the sources of egui, eframe and winit only).
- The lock inside redb at a second start.
- Whether others see the person as offline without `account.updateStatus`.
- Whether unpublished code for NET-06 and NET-07 exists; the question of 03:38 had no answer in the journal.
- All ratings "how often" and all sizes; they are judgement.
- Everything marked "works": synthetic tests only, no run against real Telegram.
