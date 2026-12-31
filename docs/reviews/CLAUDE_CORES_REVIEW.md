# Независимое ревью пяти ядер coordinator, 31 декабря 2026

Читатель нашёл, второй читатель проверил пробами. Приоритет указан после второй проверки, опровергнутые находки помечены. Данные только синтетические.

Проверены первые версии ядер, до адаптеров step-02. Что из этого уже исправлено в адаптерах, здесь не проверялось: перед подключением пройти список ещё раз.

## `crates/telegram/src/read_receipts.rs`, `455efcfa`

Better written anew, as one field and one function. The basic rule is right: the position only grows, unknown differs from zero, and all 120 orders of five news items end in the same result. I found no panic, overflow, growth or slow path, and the module compiles alone with -D warnings and passes its 6 tests. But the useful part is one `max` and one comparison. The rest does not fit us. The key repeats what `Telegram::poll_scoped` (lib.rs:1225) already guarantees. The ticket protects nothing for a chat first seen in a page, because no ticket exists before the request. The kind is not always known. The rule to forget everything on HistoryReset is wrong. If the file is kept, repair RR-1 to RR-4 first.

### RR-1, P3, строка 134

Chats which MawGram always shows as read cannot be shown as read. In MawGram own messages have two ticks in Saved Messages, in a chat with a bot (except support) and in an old group after its move to a supergroup (HistoryItem::unread, history_item.cpp:4714; History::History, history.cpp:200). Here `mark` returns NotReached when the row is eligible and Unknown when it is not, so both possible calls give the wrong answer. The header leaves special chats to the adapter, but offers it no result for them. In the same way an own post in a channel is always Unknown (line 135), while the MawGram chat list shows two ticks for it.

Воспроизведение: Probes chat_with_a_bot_is_read, saved_messages_are_read_before_and_after_any_watermark, old_group_after_its_move_is_read and own_post_in_the_list_is_read all fail. For a chat with a bot, a snapshot of 0 and message 5, the two calls give [NotReached, Unknown].

Исправление: Decide these chats before the watermark is looked at: own chat (notify_defaults.owner), GroupInfo::Migrated, bot, channel in the chat list. The worker has to send whether the person is a bot, and whether it is support. In a channel the message itself has no ticks in MawGram.

Второй читатель: The behaviour is reproduced: `mark` alone never returns Read for a chat with a bot at position 0, nor for an own post in a channel. It is not a fault of the module in ordinary use, so I lower it from P2. Lines 132-133 leave special chats to the adapter, and `Mark::Read` is public. My probe shows that one condition in the adapter gives the same ticks as MawGram's rule for every position I tried. Most of the needed facts are already in the window: - own chat: notify_defaults.owner (model.rs:1844) - moved group: GroupInfo::Migrated - bot: Kind::Bot in DialogMetadata (chats.rs:261, folder_projection.rs:690), which today is only used for folders Errors in the finding: 1. In Saved Messages only the bubble has two ticks (hasOutLayout, history_view_message.cpp:6076). The chat list draws none for a sent note, because needCheck requires out() (history_item.cpp:4705) and the server does not mark ow

### RR-2, P3, строка 148

The header (lines 6-10) demands that the state is thrown away on HistoryReset and that a snapshot asked for before it is refused. Then read messages lose their mark after a gap in the updates. MawGram never takes the position back, it only grows (History::setOutboxReadTill, history.cpp:4077). An older snapshot is still a true lower limit, so refusing it only loses information. In our window the chats are read again after a gap 5 seconds later at the earliest and at most 100 at a time (REVISIT in model/folders.rs:15, FOLDER_CHATS in lib.rs:238). After a gap for the whole account the marks of all chats are gone until then.

Воспроизведение: Probe a_gap_does_not_take_back_a_read_mark: outbox 40, message 40 is Read, `invalidate`, message 40 is Unknown. Probe a_snapshot_from_before_the_gap_is_still_true: the snapshot 40 with the old ticket is Rejected.

Исправление: Keep the position on HistoryReset. Drop it only when the account signs out or changes, or the chat leaves the list. The ticket is then not needed.

### RR-3, опровергнуто, строка 71

Unknown has two meanings: the read position is not known yet, and this row has no ticks at all. MawGram draws one tick for a sent message while the position is unknown (History::isServerSideUnread, history.cpp:3737-3743) and none for a message of somebody else. Whoever draws the row cannot tell the two apart from the result and has to repeat the check of the row.

Второй читатель: It is true that both calls return Unknown, but this is not a fault. The caller passes `eligible` in the same call, so it already knows whether the row has ticks at all and does not need to read that from the result. In my probe an adapter that returns no tick for a row which is not eligible, two ticks for Read and one tick for everything else matches MawGram's rule for own and foreign rows, with and without a known position. No wrong or lost result follows. Returning an Option would only be a matter of taste.

### RR-4, P3, строка 31

The kind of the chat is part of its identity, and a supergroup and a channel are different kinds. Our worker does not always know which one it is: for a shortened channel record it sends GroupInfo::Partial (groups.rs:236). Then no correct key can be made, and when the kind becomes known later, the position learned under the first key is lost.

Воспроизведение: Probe the_kind_can_be_learned_later: position 9 is stored while the chat is taken for a channel. Asked with the same peer as a supergroup, message 9 is Unknown, expected Read.

Исправление: Identify the chat by PeerId alone. It already separates people, ordinary groups and channels. Decide channel or supergroup only when the row is drawn.

### Что нужно для подключения

Checked against the local branch claude-review/list-time at 9f37328a, because origin/claude-review/list-time no longer exists in the clone.

WORKER
- Both updates now fall into `_ => continue` at account.rs:1999. Add arms for ReadHistoryOutbox and ReadChannelOutbox beside account.rs:1927 and 1935, and a new Event::Outbox { peer, through } beside Event::Inbox in lib.rs.
- Add read_outbox_max_id to Dialog (lib.rs:845) and fill it at chats.rs:602, with the check for negative numbers at chats.rs:539.
- After channelDifferenceTooLong, the dialog in the answer already has the value. Send it right after self.inbox(...) near account.rs:2292.
- The test inbox_updates_preserve_counts_and_ignore_outbox_and_thread_receipts (account/tests/mutations.rs:1234) demands today that the outbox update is ignored. It has to change.
- updateReadHistoryOutbox has pts and is already counted in recovery.rs. updateReadChannelOutbox has no pts (api.tl:370), so a lost one opens no gap. Only a later dialog row repairs it.

WINDOW
- Take the greater value beside Model::inbox (model.rs:1286).
- Do the same before the `continue` for known chats in append_dialogs (model.rs:860), and in the FolderChats merge before its early return for chats that are not outdated (model/folders.rs, near line 655). Otherwise newer values are dropped.
- Draw the ticks beside the time in chats/row.rs:81 and in the chat list in chats/when.rs. Nothing draws ticks today.

MISSING
- Whether the person is a bot. Only DialogMetadata knows it (Kind::Bot), and the support exception of MawGram is not carried at all.
- Own chat: notify_defaults.owner. Moved group: GroupInfo::Migrated. Both are already in the model.

TYPES: PeerId, MessageId, AccountId 1 to 100 and our generations (they start at 1) convert without loss.

## `crates/telegram/src/pinned_state.rs`, `7fd65235`

Usable after the named repairs PS-1 and PS-2; PS-3 and PS-4 are needed for the full MawGram bar. The request protection is sound: an old answer, a second answer and an answer from before an update are all refused, numbers are checked, memory is bounded, and there is no panic. It compiles alone with -D warnings and passes its 6 tests. What is missing is the ordinary life of a pin: deletion, one more pin, one pin less, a failed question. I tried the main repairs on a private copy (about 25 lines). Four of its own tests and my new test were run there and passed, together with the other two.

### PS-1, P2, строка 139

A deleted message stays pinned. The module has no call for deleted messages, and its header does not name deletion among the reasons to drop the state. After the deletion `shown` still returns the ID. An answer to a search which the server made before the deletion is accepted as well. MawGram takes a loaded message out of its list of pins as part of the deletion (History::destroyMessage, history.cpp:816). Our worker reports a deletion only as Event::Deleted (account.rs:1964, 1969 and 2085-2101). I do not know whether Telegram also sends an unpin update in this case; MawGram does not depend on one.

Воспроизведение: Probe a_deleted_message_is_not_pinned_any_more: the answer [9, 5] is accepted, then message 9 is deleted. `shown` returns [9, 5], expected [5]. Probe an_answer_from_before_the_deletion_is_not_accepted: begin, then the deletion of 9, then finish with [9, 5]. It returns true and shows 9. The second order needs a search that runs beside the worker's own commands; with a command handled in line, the update waits until after the answer.

Исправление: Add `deleted(ids)`: remove these IDs from the snapshot and cancel the pending ticket. Feed it from Event::Deleted. For private chats and ordinary groups that event has no peer, so it must reach every such chat, but no channel.

### PS-2, P2, строка 109

The bar disappears at every change of the pins. `update` (line 148) and `begin` (line 109) both throw the known list away before a new one exists. When somebody pins a second message or removes an old pin, the bar goes away until the server has answered again. If that question fails (flood wait, timeout), the pins stay hidden although they are known. There is no call for a failed question, so the window cannot see that it should ask again. MawGram keeps the bar and adds or removes just the message named in the update (api_updates.cpp:1461 and 1503, HistoryItem::setIsPinned in history_item.cpp:2027).

Воспроизведение: Probes the_bar_stays_when_a_second_message_is_pinned, the_bar_stays_when_an_old_pin_is_removed and a_failed_question_keeps_what_is_known all fail: after a valid list, `update` or a new `begin` makes `shown` return None.

Исправление: Let `update` take the pinned flag and the IDs of the update. Remove IDs on unpin and insert them by falling message ID on pin; MawGram also orders pins by message ID. Cancel the pending ticket, but keep the list. Do not clear the list in `begin`, only replace it in `finish`. Add `failed(ticket)`. Keep the full clearing for lost rights, HistoryReset and logout.

### PS-3, P3, строка 122

A chat with many pins gets no bar if the pages are put together, and never the number of a pin. A list of more than 128 IDs is refused as a whole, although one ticket takes only one complete list, so whoever loads two pages of 100 loses both. The module also does not keep the total number which messages.search returns as `count`. MawGram needs it for the title "Pinned message #N" and for the marks at the side of the bar (WithPinnedTitle in history_view_pinned_bar.cpp, PinnedTracker::refreshCurrentFromSlice).

Воспроизведение: Probe a_chat_with_many_pins_has_a_bar: 200 correct IDs, `finish` returns false and `shown` returns None.

Исправление: Keep the newest 128 IDs and set complete to false instead of refusing the list. Add the total number to Snapshot.

### PS-4, P3, строка 156

A question about the state deletes it. `shown` with admitted = false clears the list, and the header asks for the same when the chat is hidden or changed. Every return to a chat therefore needs a new messages.search. MawGram keeps the pins of a chat while another one is open. Our waits are kept per method (wire.rs:586), so a flood wait caused by these questions also blocks the user's own search in a chat.

Воспроизведение: Probe known_pins_survive_a_look_at_another_chat: a valid list, `shown` with false, then `shown` with true returns None.

Исправление: Let `shown` take &self and only hide the list when the view is not admitted. Clear it only for lost rights, HistoryReset and logout. Changes in a hidden chat still arrive as updates and can be applied as in PS-2.

### Что нужно для подключения

Checked against the local branch claude-review/list-time at 9f37328a.

WORKER
- PinnedMessages and PinnedChannelMessages now fall into `_ => continue` at account.rs:1999. They are already checked and counted for gaps in chats.rs:81 and recovery.rs. Add two arms there and an event which carries the peer, the pinned flag and the IDs.
- Add a command with request, peer and Weak<()>, like Command::Profile. The module's own Ticket is a plain copy and cannot stop a command which still waits in the queue.
- Run it as a new PageRequest::Pinned in chats::history. The messages.search call there (chats.rs:656) has the empty filter fixed at line 664; it needs InputMessagesFilterPinned and has to return `count`.

WINDOW
- A new model file beside model/find.rs. Feed it from Event::Deleted (model.rs:2142), Event::HistoryReset (model.rs:1949) and Event::Groups when the chat becomes unavailable.
- The module keeps IDs only. The text of the bar can come from Command::Answered (up to 100 messages by ID, one line each). A click can use Command::SearchContext.
- Draw the bar in chats.rs between the header and the rows.

WATCH OUT
- Waits are kept per method (wire.rs:586). A flood wait for an automatic pin question also blocks the user's own search in a chat, because both are messages.search.
- MawGram marks a chat as having pins from pinned_msg_id of the full record or the pinned flag of a message. We project neither, so without them every opened chat costs one question.
- Not covered: pins of the old group after its move to a supergroup, pins of one forum topic, and the user's choice to hide the bar.

TYPES: PeerId, MessageId and Scope convert without loss, and the kind follows from the sign and size of PeerId alone.

## `crates/telegram/src/upload_plan.rs`, `229bbfad`

Better written anew. The arithmetic is right: my probe ran every size from 1 to 262144 bytes, and 50,000 random orders of events gave no gap, no double part and no panic. But the module only orders at most four parts of a file of at most 256 KB, one part at a time, and it cannot send a part a second time (UP-1). That repair changes its state machine. A larger limit would change it again: MawGram has up to 1 MB on the way in one upload session (file_upload.cpp, MaxUploadPerSession) and uses saveBigFilePart for large files. Our own reader already allows 512 KB for one received photograph of at most 1280 points (picture.rs:20), so many ordinary photographs would be refused. The stage identity and the digest are not needed if the worker owns the bytes: a loop like `fetch` in documents.rs:445, with a repeat for each part, does the same with less code. If only files up to 256 KB are wanted, the module is usable after UP-1 and UP-2.

### Что нужно для подключения

OUR CODE: this clone has no `origin/claude-review/list-time`. I read the local branch `claude-review/list-time` at 9f37328a09e0df71e75591b8fc47c455a9e8d7ff.

WHERE: a new Command::SendFile in crates/telegram/src/lib.rs, with its FailureScope and its check in `validate`. It would run in account.rs `execute`, beside Command::Download (1471) and Command::Send (1481). The parts should go through `Courier::ask` (wire.rs) in a task of their own, like the picture lane (picture/lane.rs), because a request made inside `execute` stops text messages for up to 30 seconds per part. The last step belongs beside `chats::send` (chats.rs:920).

TYPES: easy. The account is scope.account.0 (1 to 100 on both sides), our generation starts at 1, and the peer is PeerId.0. The user's Weak<()> ticket is not known to the module: the adapter must check it before each part and call `cancel`. The schema agrees: 64 KB parts are allowed, and inputFile needs id, parts, name and md5. The md5 crate is already in Cargo.lock through grammers.

MISSING ON OUR SIDE:
1. A journal entry for a file. Outbox `Intent` holds text only, and `valid_text` refuses an empty text, so a file without a caption would make the saved journal count as corrupt.
2. The sendMedia request itself, with file name, MIME type and attributes, and the stored random_id.
3. The wait of upload.saveFilePart shared with the background requests (`share_waits`).
4. A window to choose the file. The system dialog helper picker.rs exists.

## `crates/telegram/src/global_search.rs`, `3d63120e`

Usable after the repairs GS-1 and GS-2, better also GS-3 to GS-5. The core holds: the ticket and the scope refuse late answers, the memory is limited (1000 results, 20 cursors), and 20,000 random orders of events gave no panic, no double result and no accepted late answer. The faults concern how a search ends, how it fails, and rows which are refused later.

### Что нужно для подключения

OUR CODE: read at the local branch `claude-review/list-time`, 9f37328a09e0df71e75591b8fc47c455a9e8d7ff (the origin ref does not exist in this clone).

WHERE:
- lib.rs: a new Command::GlobalSearch and its event, beside Command::Search, with a FailureScope and a check in `validate`.
- account.rs: `execute`, beside Command::Search (1253).
- chats.rs: a new request function beside `history` (636). `history` itself cannot be used, because it answers Protocol when a row belongs to another chat.
- Window: `Search` can live in the model like model/find.rs. The field is the one in chats/filters.rs:58, whose 128 characters always fit into the module's 512 bytes.

TYPES: easy. Scope::new(account.0, generation), Hit::new(peer.0, id.0). Our generation stays the same during a reconnect, so results stay visible. The module's names Scope and Ticket also exist in our crate, so use them with the module path. The schema agrees: messages.searchGlobal of layer 233 takes offset_rate, offset_peer and offset_id. `chats::cache` and then `chats::resolve` give the address of the last row. If `resolve` finds nothing, end the paging quietly.

THE ADAPTER MUST ADD:
1. folder_id = 0. MawGram sends it unless the search was opened from the archive (dialogs_widget.cpp:3613-3623). Without it, archived chats appear in the ordinary search. The module's request has no field for this, and changing between the main list and the archive needs a new Search.
2. The trimmed query. The module sends outer spaces, MawGram trims.
3. The rows themselves. The module keeps only chat and message numbers, so the window must keep text, date and chat name.
4. Removal of deleted messages. The module cannot remove a result; our in-chat search does it in `remove_matches` (find.rs:100).

MISSING ON OUR SIDE: opening a result in a group or channel which is not in the loaded list. Command::PeerDialog accepts only private chats (lib.rs:1563), and `Model::open` needs a loaded row. After that, Find::Answered(id) can already show the message. A failed search must also be treated as a passing trouble (`passing` in account.rs), otherwise a slow answer takes the account offline.

## `crates/desktop/src/folder_badges.rs`, `663ec4f3`

Better written anew, as a small recount inside FolderState. The arithmetic is correct and I found no P1 or P2 fault. It compiles alone with Rust 1.101.0 and 1.95.0. In 40,000 random changes the running totals matched a fresh snapshot and MawGram's rule (chats with unread messages + marked chats, muted ones apart). No panic, overflow or accepted stale ticket was seen. Reason for rewriting: the module only does the final addition. The hard parts stay with the caller: membership in every folder, mute deadlines, completeness, and noticing each change. Its revisions, tickets and replace() need a hook at every place where our model changes a chat's count, mark, mute, archive state or group, and our model has no such revision numbers. Any change of completeness, a mute that ends, or changed defaults still needs a full snapshot. Measured with our real Folder::membership on 10,000 synthetic chats, both ways gave identical numbers: - 10 folders: plain loop 3 ms, module snapshot including building its rows 66-68 ms. - 30 folders: plain loop 22-26 ms, module 70-83 ms. Our code already recounts this way for the taskbar number (app/desktop.rs, fn unread, at most every 250 ms). If the module is kept, it is usable after the two repairs below plus the adapter work under 'connection'.

### FB-1, P3, строка 15

The module accepts at most 10,000 chats, but our Model keeps up to 100,000 (model.rs:377). The background reader stops shortly before 10,000, but ordinary scrolling and the archive can go past it. Above the limit, snapshot() fails, so every tab loses its badge. If the limit is reached by a live change, replace() refuses the new chat, but badge() still answers with the current ticket and says complete: true, although a chat is missing. The tab limit has the same mismatch: 100 folders plus 'All chats' are 101 tabs, which our FolderSet accepts and the module refuses. Telegram allows far fewer folders, so the tab limit has no effect today.

Воспроизведение: Probe file cores/folder_badges/probe.rs. - p2: snapshot() with 10,001 rows returns Err(Budget). - p2b: a snapshot of 10,000 unread chats, then replace() for a new chat with 5 unread messages returns Err(Budget). badge() then returns chats: 10000, complete: true. - p1: Tab::All plus Folder(1) to Folder(100) returns Err(Budget).

Исправление: Use the model's own limit for chats and MAX_FOLDERS + 1 for tabs. Alternatively count the first MAX_DIALOGS chats, as FolderState::project does with take(), and report the result as incomplete. After a refused replace(), every affected tab must stop saying complete: true until the next snapshot.

### FB-2, опровергнуто, строка 270

While a tab is incomplete, the result does not tell whether the counted chats are all muted or whether their mute state is unknown. MawGram draws the badge grey when every counted chat is muted, also while the list is still loading. Here unmuted_complete is false in both cases, and the number of chats with unknown mute is not returned. The window can therefore pick the wrong colour, and the wrong number if muted chats are not to be counted. In our program this can last: the archive is not read in the background, so a folder that can contain archived chats stays incomplete. The mute state of community chats is always unknown (notify_defaults.rs, fn of).

Второй читатель: Refuted as a fault. The observation is true: in an incomplete tab, a muted chat and a chat with unknown mute state give the same Badge. The conclusion, that the window can pick a wrong colour or number compared with MawGram, is not. MawGram does not separate the two cases either. NotifySettings::isMuted ends with 'return true' when no setting is known (data_notify_settings.cpp:560). History takes this value as its muted flag (history.cpp:200), and computeUnreadState counts such a chat in chatsMuted and marksMuted (history.cpp:3110-3123). The folder tab then compares count with muted (chat_filters_tabs_strip.cpp:245-248). An unknown mute state is therefore drawn grey, and left out when muted chats are not counted. The module already gives exactly this: grey when total.chats > 0 and unmuted.chats == 0, and unmuted.chats as the number without muted chats. The completeness flags are not need

### Что нужно для подключения

Code read at 9f37328, the local branch claude-review/list-time. The ref origin/claude-review/list-time does not exist in this clone, and I did not fetch.

WHERE IT CONNECTS
- Counting: the closure in FolderState::project (crates/desktop/src/folder_view.rs:220) already builds DialogFacts for every chat. It should become its own function. Then call the public Folder::membership (folder_projection.rs:134) for every tab, and count Tab::All as 'not archived'. MawGram also leaves the archive out of 'All chats' (MainListMapUnreadState).
- Trigger: Model::prepare_folder_frame (model/folders.rs:839, called from chats.rs:2342). Today it does nothing while 'All chats' is open, and the dirty flag is set only while a custom folder is open. Badges need their own flag, set for every event, like count.changed in app/desktop.rs:115.
- Drawing: folder_view::show (folder_view.rs:372, selectable_label), called from chats.rs:642.

TYPES
Scope (plain u64 instead of AccountId), Tab (same as TabId), Membership (two values instead of three), peer (i64 instead of PeerId) and Invalid are all duplicates and need converting. Using our own types would be simpler.

WHAT IS MISSING ON OUR SIDE
1. TabSpec.complete cannot be computed for a folder that is not open. FolderBook::needs_pages and named answer only for the selected folder. Folder.rules and has_types are private.
2. The chats are not all loaded. The background reader (model/whole_list.rs:85) reads only the ordinary list, never the archive, and runs only when a desktop shell exists, which is Windows only. Archive pages and chats named by a folder are requested only for the open folder (folders.rs:512). MawGram reads the archive if any folder can contain archived chats (archiveNeeded) and loads the named chats of all folders. Without that, a folder's number would jump when the folder is opened.
3. Mute deadlines are tracked only if the open folder excludes muted chats (track_mute, folder_view.rs:215 and 254). Badges need the earliest deadline of every muted unread chat, archived ones included.
4. The setting includeMutedCounterFolders does not exist yet (PARITY_MATRIX.tsv:462, not started; MawGram's default is on). It is separate from the taskbar setting count_muted.

RULES FOR THE ADAPTER
- Show chats, not messages: total.chats, or unmuted.chats if the setting is off. MawGram hides zero.
- Take the count from Dialog.unread and unread_mark, not from DialogFacts.read. That field stays 'unread' for an open chat which has just been read.
- Take mute from the folder facts, so that Saved Messages and the service chats count as not muted.
- Leave out groups for which group_unavailable is true, as unread_chats in model/notices.rs:115 does.
