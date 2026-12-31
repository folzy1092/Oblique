# Sending reactions: plan for OB-REACTION-SEND-01

Written on 30 December 2026 from reading, on an older main (`b18980a`). Nothing was built, run or sent. Line numbers have moved since then, the text kinds and entities (B-1) are in main by now. Oblique paths: `tg/` = crates/telegram/src, `ui/` = crates/desktop/src. MawGram 0.7.0: dmr = data/data_message_reactions.cpp, hiw = history/history_inner_widget.cpp, tl = mtproto/scheme/api.tl, lang = lang.strings. `[NC]` = not confirmed in code.

## A0. What exists today
| what | where |
|---|---|
| read-only totals, 8 fixed emoji | `tg/reaction_counts.rs:14`, `counts()` :17-43 |
| the whole row is hidden for `min`, tags, `top_reactors`, any other emoji, custom, paid, a count outside 1..=2 | same, :19-41 |
| `chosen_order` is read by nobody, so "my reaction" is unknown | same, :26 |
| replies are excluded (`reply_to.is_some()`); only a user peer that is not me | `snapshot()` :45-67 |
| only a cached non-bot person | `Page::collect` :76-95 |
| only `TextKind::Plain`, no document | `message()` :270 and again `ui/model/reaction_counts.rs:48`, `ui/chats/reaction_counts.rs:45` |
| 12 chats x 512 rows; shown only if the packet date is **strictly** newer; an equal second clears the row | `Row::replace` :162-174, `CHATS`/`ROWS` :177-178 |
| two clocks: a loaded page is dated with the **computer's** clock, a live packet with the server's date. A packet more than 1 s ahead of the computer or 6 s old has no date at all and clears the row | `Watches::history` :251; `tg/typing.rs:19-20`, :40-73 |
| each new projection of a row removes its counters; the counters follow in a separate event | `ui/model.rs:240` |
| gates "private chats only" lie in five places | `snapshot()`, `Watches::update`, `tg/chats.rs:585`, `tg/account.rs:1338` and :1449 (`typing.allows`), `ui/chats.rs:1109` (`direct`) |
| updates: `updateMessageReactions` only; all counters cleared when the event queue is more than half full | `tg/account.rs:1450-1461`, :1480 |
| chips cannot be clicked; `pressed()` only stops the click from unlocking read receipts. They are drawn below the bubble, before the `continue` for bubbles outside the view | `ui/chats/reaction_counts.rs`, `ui/chats.rs` about :1150-1166 |
| pure model of a change (tickets, unknown result, reconcile), 15 tests, **not declared in lib.rs, used by nothing** | `tg/reaction_state.rs`, OB-REACT-01 |
| double click: `Reaction` is stored and imported, but `available()` is false, the settings list omits it, text «Реакция недоступна» | `ui/theme.rs:34-75`, :438-470; `ui/chats/double_click.rs:97` |
| right `SendReactions` is parsed for groups, only displayed | `tg/groups.rs:107`, :167; `ui/chats/details.rs:56` |
| `hide_reactions_private/groups/channels`, `exd_shot_hide_reactions` are imported, wired to nothing | crates/migration/src/rules.rs:54, 71-73 |
| there is no quick-reaction setting | - |

`reaction_state.rs` does not fit as it is: `Choose` at the limit returns `Err(Limit)`, but with the usual limit of 1 choosing another emoji must **replace**; `Snapshot::new` wants a monotonic revision, and `updateMessageReactions` has none (no pts, tl:422).

## A1. Requests
**1. `messages.sendReaction#d30d78d4`** (tl:2764; dmr:1481-1512) → `Updates`

| field | value |
|---|---|
| `peer`, `msg_id` | the chat and the message |
| `reaction` flags.0 | **the whole own set after the change**, never a difference. Set empty: the flag is absent, this is "remove". The heart is sent as the server writes it, "❤" **without** U+FE0F |
| `add_to_recent` flags.2 | only when chosen in the picker, not for a chip click or the quick reaction. A-1: never set |
| `big` flags.1 | never set, MawGram does the same |

- Own limit: app config `reactions_user_max_default` (1) / `reactions_user_max_premium` (3) (dmr:112-118). At the limit MawGram keeps the first `limit - 1` own reactions and drops the **newest** one (dmr:1926-1970). With limit 1 this is a plain replacement. A fast second click cancels the first request and sends the new set (dmr:1481-1490).
- **Spelling of the heart.** `counts()` turns the server's "❤" into "❤️" (with U+FE0F), and that is the form in `ORDINARY_REACTIONS`. MawGram sends the server's own string back. So: turn it back before sending, and compare own sets and answers in one form. Whether the server accepts the other form is [NC].
- A paid reaction is never in the vector (dmr:1500). A custom one **is**: if my set has a custom emoji and I send only ordinary ones, the server drops the custom one without a word.
- MawGram on failure only forgets the request: no rollback, no text (dmr:1507-1509). Do not copy that.
- Errors, names from memory [NC]: `REACTION_INVALID`, `REACTIONS_TOO_MANY`, `MESSAGE_NOT_MODIFIED`, `MESSAGE_ID_INVALID`, `CHAT_WRITE_FORBIDDEN`, `PREMIUM_ACCOUNT_REQUIRED`. In Rust all 400/403/406 become `Denied` (`tg/wire.rs:104`). Only `MESSAGE_NOT_MODIFIED` needs a type: it means "already so", success. The type exists: `RpcFailure::NotModified` (`tg/wire.rs:83-101`) needs one more arm for `SendReaction::CONSTRUCTOR_ID`. Match it **before** `?`, because `?` turns it into `Denied`.

**2. Fresh read before the write (and after an unknown result, on «Проверить»):** `messages.getMessages` (user, basic group) or `channels.getMessages`, one id. Send it through `mute_change::read` (`tg/mute_change.rs:36-50`): 8 s, a slow or odd answer refuses this one action and the connection stays. The preflight in `tg/actions.rs` cannot be reused: it accepts only own `plain_text` rows with a known hash. `messages.getMessagesReactions` (tl:2765) is lighter, but MawGram never uses it in private chats (dmr:1516-1518), so its answer there is [NC]. Use it only from A-2b, for groups and channels.

**3. Which emoji are allowed (A-2b):**
- `messages.getAvailableReactions#18dea0ac hash` (tl:2768). Each entry has 5 to 7 `Document` objects (tl:1545): a large answer, size [NC], limit is 8 MiB (`wire.rs:21`). Keep only emoji, title, `inactive`, `premium`, and the hash. MawGram refreshes hourly (dmr:48). Oblique: once per connection, on the first opening of the picker.
- chat: `chatFull.available_reactions` flags.18, `reactions_limit` flags.20 (tl:111); `channelFull` flags.30 and flags2.13 (tl:112). **Field absent = nothing allowed** (default type is `Some` with an empty list, data/data_peer.h:139). `chatReactionsAll` = all active ordinary emoji. `chatReactionsNone` = none. `tg/profile.rs:428-431` already makes these two reads.
- private chat: everything is allowed (data/data_peer_values.cpp:648-660), no read needed.
- different emoji on one message: `reactions_limit`, else app config `reactions_uniq_max` (11). At the limit only emoji which are already there are offered (dmr:206-240).

**4. Quick reaction (A-3):** `config.reactions_default` flags.15 (tl:529; dmr:397-415). It belongs to the **account on the server**, not to the program. Changing it = `messages.setDefaultReaction` → `Bool` (dmr:512), visible on all devices. `help.getConfig` is called today only at sign-in (`tg/auth.rs:204`). The answer also carries `autologin_token`: wipe it, as :205 does. `updateConfig` means "read it again" (api/api_updates.cpp:2216).

**Not used:** `getTopReactions`, `getRecentReactions`, `getMessageReactionsList`, `sendPaidReaction`, tags.

## A2. When it is offered
MawGram (history/history_item.cpp:3886; hiw:2974-3110; history/view/history_view_element.cpp:3065-3130):
- private chat: always. Basic group and supergroup: the right `SendReactions`. Channel: no right is checked, the allowed list decides
- not for a local, scheduled or service row
- click on a chip toggles that emoji. An emoji which is already on the message may be clicked without Premium. Picker = strip above the context menu, and a corner button if `cornerReaction` is on. Order: quick reaction and own favourites, top, recent, full list (dmr:196-320); ordinary emoji are not filtered by `premium`
- double click: only if the action is "Reaction" (default is 0 = Reply, extera_config.cpp:138), the cursor is **not over text**, nothing is selected, and the quick emoji is in the allowed list
- "Edit" by double click on a message that cannot be edited falls back to a reaction. Oblique refuses that on purpose (`double_click.rs:97`). Keep the refusal
- `hide_reactions_*` (default off) hides only the **chips under the messages** in that kind of chat (history_view_element.cpp:3068-3083). The picker and the double click stay

Oblique, additional conditions: `may_copy(m, peer)` (authorized, open, not restricted), no unknown result for this message, no other change in progress in this chat, `!hide.text` in streamer mode, row is not `Acknowledged`.

## A3. What comes through updates
- `updateMessageReactions` (tl:422): full set, but `min` = without my choice. Then take the counters and **keep** the known own choice; today the row disappears.
- The first reaction on a message arrives as an **edit** of the message (comment at dmr:1517; the condition there is "no refresh time yet, or a user chat"). That **every** reaction in a private chat comes as an edit is only an inference [NC]. Oblique must take both kinds. The EditMessage path already calls `snapshot()` (`account.rs:1597`), so the counters follow.
- **Such an edit goes through the whole projection:** `Timeline::upsert` removes the counters of the row, and the row leaves the search results. So nothing which must survive a reaction (the "not confirmed" mark, an opened spoiler, an open link window) may hang on "the row was projected again".
- The answer of `sendReaction` is the same kind of packet. Handle it like the answer of an edit (`actions.rs:349`): find the one update for this peer and id, ignore the rest.
- **The own answer always comes twice.** Grammers also puts the Updates of an RPC answer into the update stream (grammers-mtproto `mtp/encrypted.rs:544-552`, grammers-mtsender `sender.rs` `process_own_update`), with the same date.
- Large groups and channels: MawGram does not rely on updates and re-reads **visible** rows every 20 s (dmr:1513-1535). Whether the server sends updates there is [NC].
- After a reconnect the open chat is loaded again and brings a full snapshot.
- `updateRecentReactions` (tl:431): ignored.

## A4. Risks
- **Unknown result.** The request carries an absolute set, so a repeat cannot double anything. Still no automatic repeat: it could undo a choice made meanwhile on the phone. After `Timeout`, `Offline`, `Server`: the chip says "not confirmed", further clicks on this message are refused until a fresh snapshot of **this** row arrives (reload of the chat or «Проверить»).
- **Connection.** An `Err(Timeout)` or `Err(Offline)` which leaves `command()` drops the connection; only Edit has an exception (`tg/account.rs:397-411`). Do not add a second exception. Do it like `VotePoll` (:842-857): the failure goes **into the event** (`Event::Reacted {…, result: Err(..)}`), the command itself succeeds, the loop stays as it is. Then the arm must call `self.scoped_wait(seconds, None)` for `FloodWait` by itself.
- **Stale commands.** `Input::Stale` answers only the scopes in its list (`tg/account.rs:661-687`), the rest is `_ => Ok(())`. `FailureScope::Reaction` must be added there, otherwise the chip waits forever.
- **Blocking.** The worker does one thing at a time. A click = one read + one write, about two round trips, at worst 8 s for the read (`PATIENCE`, notify_defaults.rs:52) + 30 s for the write (`RPC_TIMEOUT`, wire.rs:20). Meanwhile no messages arrive. MawGram skips the read. It is needed here: without it a reaction set on the phone, or a custom one, is overwritten. The write may not be cut short, that makes the result unknown.
- **Fast clicks.** One change in flight per account; further clicks are ignored while the chip is waiting. No queue of 32 reactions.
- **Flood wait.** Nothing to add: `Wire::raw` already calls `limits.check(method, None)` for every request (`tg/wire.rs:379-381`). Only do **not** list the command under `outbound` in `command()`: with a destination a limit for reactions would also stop messages to that chat (`Limits::check`, outbox/limits.rs:205).
- **Same date.** An equal date clears the counters today, and the own answer always comes twice (A3). Without a change the chip disappears after **every** own click. Needed in A-1: same date + same contents = keep; the confirmed answer is stored without comparing dates and wins over a packet with the same or an older date. Same date + other contents: hide and mark for one re-read.
- **Clock of the computer.** If it runs ahead of the server, a page loaded now is "newer" than the next real packet, and that packet clears the row. Take the date of a page from `mute::Loaded::server(now)` (`tg/mute.rs`, the worker already has it as `self.mutes`), not from `now()`. It is known only after `getState` or the end of the common difference, before that it is `None`; whether a page can be loaded earlier is [NC]. The confirmed answer must not depend on it in any case.
- **Counters under load** are wiped when the queue is half full. That must not clear the "not confirmed" mark: keep it in the desktop model, not in the counters.
- **Memory.** Own choice = 1 bit per entry. With server emoji (A-2a) use `Arc<str>` from the catalogue; `reaction_bytes()` (`ui/model/reaction_counts.rs:21`) charges for 8 entries, raise it to the real number (max 11 + mine).
- **Privacy.** A reaction is visible to others at once and may send a notification to the author [NC]. So: only a direct click, never on hover, never by an unavailable double click. With streamer `hide.text` the chips are still drawn today: they tell something about a hidden message. Recommended: hide them together with the text.
- **Account change, lock, sign-out.** The command carries `Scope` and a `Weak<()>` ticket as `CheckEdit` does. Dead before the write: nothing is sent. Dead after the write: the late event finds another scope and is dropped. The set of unconfirmed rows is cleared with the model; the next load shows the truth.
- **Saved Messages:** reactions there are tags (history_item.cpp:4045). Not offered.

## A5. Smallest useful version

### A-1. Private chats: put, change, remove (about 1200 lines, half of them tests)
- Projection: `ReactionCounts` becomes a list of `{emoji, count, mine}` + `editable`. `editable` is false if my set holds a custom, paid or unknown emoji. Lift the limits "Plain only", "no document", "no reply" for private chats. Unknown emoji: show the known chips, `editable = false`, instead of hiding everything.
- `Command::React {request, scope, peer, id, shown, wanted: Option<&'static str>, ticket}`, `Event::Reacted {request, peer, id, result}`, `FailureScope::Reaction(request)` (also in the `Input::Stale` list).
- Worker, new `tg/reaction_send.rs`: ticket and scope → resolve → person, not me, not a bot (as `Page::collect`) → read the one message → own set equal to `shown`, else `Changed` with the new counters → build the set → `sendReaction` → accept exactly one matching snapshot whose own set is the wanted one, else `Unconfirmed`.
- The set: own set empty or one ordinary emoji → replace it by the wanted one, or by nothing. **Two or more own** (Premium) → only removing one is offered, nothing can be lost. A Premium person with one own reaction gets a replacement, not a second one as in MawGram: say so in the README.
- `Row::replace`: same date + same contents keeps the row; new `confirm()` for the answer (A4).
- Desktop: chips become buttons, mine is filled; their click areas are registered where the chips are drawn, below the bubble, so they do not overlap its click; context menu row with the 8 known emoji. Waiting: chip is pale. No count is changed before the answer.
- Texts: «Поставить реакцию» · «Убрать реакцию» · «Реакция не подтверждена. Проверьте сообщение.» · «Проверить» · «Реакция изменилась на другом устройстве.» · «Telegram не принял эту реакцию.»
- Files: `tg/reaction_send.rs` (new), `tg/reaction_counts.rs`, `tg/lib.rs`, `tg/account.rs`, `tg/wire.rs` (one error), `account/tests/reaction_send.rs` (new), `account/tests/reaction_counts.rs`, `ui/model.rs`, `ui/model/reaction_counts.rs`, `ui/chats.rs`, `ui/chats/reaction_counts.rs`, `tools/schema.py`, `TL.tsv`.

### A-2. Groups and channels, in two parts
One step would be larger than 1200 lines, because the gates lie in more files than one would think.

**A-2a. Counters in groups and channels, and my click on an existing chip (about 800 lines [NC])**
- Worker keeps counters for any open chat: counts up to `i32::MAX`, up to 11 + mine emoji, `min` handled. `ui/model.rs` `reaction_timeline` accepts groups.
- Open all five gates of A0. `typing.allows` is a rule for private chats (`retain` in `tg/account.rs:1338`, :1449): it must not clear or keep groups, they need their own rule from `groups.get(peer)`.
- Numbers above 999 in short form.
- Files: `tg/reaction_counts.rs`, `tg/reaction_send.rs`, `tg/chats.rs`, `tg/account.rs`, `ui/chats.rs`, `ui/chats/reaction_counts.rs`, `ui/model.rs`, `ui/model/reaction_counts.rs`, tests.

**A-2b. Which emoji are allowed, picker, refresh (about 900 lines [NC])**
- `Command::ReactionChoices {peer}`: full read of this chat + catalogue if not loaded. Bound 8 s with `wire.within` (only reads). Result: ordered list (chat order, else catalogue order), limit, "not allowed here".
- Rights: `groups.get(peer)`: neither `personal` nor `defaults` contains `SendReactions` (the owner and any admin are exempt, data/data_peer.cpp:1852-1905), the group is active. MawGram also lifts default limits for people who boosted the group; Oblique does not know the boosts, so there the button is missing although Telegram would accept it.
- Refresh with `getMessagesReactions` for visible rows of the **active** window: only if a visible row has reactions, 20 s, one request of at most 100 ids [NC limit], never while a command waits. This is constant background traffic: see decisions.
- Text: «В этом чате нельзя ставить реакции.» (lang:6864)
- Files: `tg/reaction_choices.rs` (new), `tg/reaction_send.rs`, `tg/profile.rs` or a shared reader of the full chat, `tg/account.rs`, `tg/lib.rs`, `ui/chats/reaction_picker.rs` (new), `ui/chats.rs`, `ui/chats/reaction_counts.rs`, `ui/model/reaction_counts.rs`, tests.

### A-3. Quick reaction, double click, hiding (about 550 lines)
- Read `reactions_default` with `help.getConfig` once per connection, on the first need, and again after `updateConfig`. Wipe `autologin_token` in the answer. Custom or empty → "not available".
- `DoubleClick::Reaction` becomes available; the settings list shows it. If my reaction is the quick one, remove it. If it is not in the allowed list of the chat: nothing is sent, a notice.
- Settings show the quick emoji, and a choice sends `setDefaultReaction` once, with the note «Меняется для аккаунта на всех устройствах».
- Wire `hide_reactions_private/groups/channels`: text «Реакции будут полностью скрыты из интерфейса.» As in MawGram it hides the chips only; the menu row and the double click stay
- Files: `tg/reaction_choices.rs`, `tg/lib.rs`, `tg/account.rs`, `ui/theme.rs`, `ui/chats/double_click.rs`, `ui/chats/reaction_counts.rs`, `ui/profile.rs`, `ui/wizard.rs`, `ui/appearance/portable.rs`, PARITY_MATRIX.tsv rows 111-112, 167-169.

**Left out:** custom and paid emoji, `big`, animation, who reacted, tags in Saved Messages, unread-reaction badge, recent and top order, corner button, right-click gestures, reactions in snapshots.

## A6. Synthetic tests
- exact bytes for put, change, remove: flag 0 absent on remove, `big` and `add_to_recent` never set
- own set: empty, one, two, custom + ordinary, paid; the last three never send a set which loses something
- fresh read shows another own choice, a deleted message, another peer, two rows: nothing is sent
- answers: matching, two matching, none, another id, `min`, another own set. Only the first is success
- timeout, offline, 500 after dispatch: "not confirmed", no second request, connection kept on timeout; the next snapshot of this row clears the mark, a snapshot of another row does not
- `MESSAGE_NOT_MODIFIED` is success; flood wait stops reactions but not messages to the same chat
- the same answer comes a second time through the update stream, with the same date: the chip stays
- heart: "❤" from the server, "❤" in the request, both forms are equal when own sets are compared
- clock of the computer 10 minutes ahead and 10 minutes behind: the confirmed answer is shown
- a command which became stale in the queue gets `Reacted` or `Failed` with `Stale`, the chip does not wait on
- a reaction arrives as an edit of a row with the "not confirmed" mark of **another** row, with an open spoiler, with an open link window: all three stay
- double click and a fast second click: one request
- older packet after the confirmed answer; same second with equal and with other contents
- queue under pressure: counters cleared, the unconfirmed mark stays
- ticket dropped, lock, account switch, sign-out: before the write nothing is sent, after it nothing is shown in the other account
- streamer `hide.text`: no chips, no picker, accessible text says nothing about reactions
- double click "Edit" on an incoming message still sends nothing
- A-2b: absent field = nothing allowed; All, Some, None; banned right personal and default; limit reached offers only existing emoji; catalogue not modified, larger than 8 MiB, duplicates, 10 000 entries
- a click on a chip does not unlock read receipts and does not start a double click

