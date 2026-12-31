# ADR R1 · Telegram transport and authentication

**Decision for G1–G2** · Use Grammers 0.12.0 for the Rust integration and retain the release gate. No real account, service request, message, payment or sign-out has been used for verification.

## Evaluated engines

| Candidate | Evidence from upstream | Decision |
| --- | --- | --- |
| [TelegramMessenger/mtproto-engine](https://github.com/TelegramMessenger/mtproto-engine/tree/21baadcd1cf22e088d8310c0d86767efb5abff77) | HEAD 21baadcd, 0.1.0, GPL-2.0-or-later, Rust 1.96.1. Its Cargo manifest and README describe a Rust core, socket runtime, fake server, network simulator, fuzz and benchmark tools. TelegramCore still provides the high-level API and Swift MTContext integration. | A strong option for a later engine comparison. Building a desktop account client requires a separate application TL layer, update policy and session adapter. Shared state with an Apple client gives no evidence of Qt profile compatibility. |
| [Grammers](https://codeberg.org/Lonami/grammers) | Cargo package 0.12.0, VCS e61cf8585e1e9969ab81eda9fb4725a1500e2d86, MIT OR Apache-2.0. Rust 2024, generated layer 233, pluggable Session, password verification, typed RPC, message boxes with gap and difference handling. | Chosen for the working Rust path. Default SQLite storage disabled. The high-level code request helper contains panic paths for some login replies, so the adapter handles those variants through typed TL. All protocol cryptography stays in the dependency. |
| [TDLib](https://github.com/tdlib/td/tree/61f2c63ee8aa0020f00d1d937b3eefb47a466767) | HEAD 61f2c63e, BSL-1.0. Upstream documents ordered updates, networking, encrypted data and a C/JSON interface. | A hybrid fallback would require C++ shipping, FFI review and a separate encrypted database lifecycle. No evidence for opening Qt tdata or for a complete media calling stack. |

No independent audit of the selected transport or password implementation has been established. Neither alternative has been benchmarked in the same desktop client. Comparative CPU, RSS, throughput, size and tail latency on Windows x64 and macOS arm64 remain open. Upstream numbers cannot establish Oblique performance.

## Source correspondence

MawGram commit 005e8da85278b1840fb67e38e31a21a6d253cd76 was inspected read-only.

| Source under Telegram/SourceFiles | Oblique |
| --- | --- |
| intro/intro_phone.cpp, intro_code.cpp, intro_password_check.cpp, intro_qr.cpp | auth.rs and wire.rs handle phone challenges, QR refresh, migration, password verification and typed failures. The official API credentials must be the project's own. |
| main/main_domain.h and .cpp | The reference has both account caps set to 100. One worker belongs to one local account and screen generation. Synthetic roster limits are independently checked in migration. |
| apiwrap.cpp, data/data_histories.cpp | chats.rs projects dialogs, history pages, search, read-through receipts, typing and plain text replies. An outgoing random ID is committed before invoking messages.sendMessage. |
| api/api_editing.cpp, data/data_histories.cpp | actions.rs checks one outgoing plain-text message before an edit or a confirmed deletion from the user's own history. |
| window/window_peer_menu.cpp, apiwrap.cpp | actions.rs sets a single dialog's pin or archive state. account.rs also handles individual changes from other sessions. |
| api/api_updates.cpp | account.rs uses Grammers MessageBoxes with account and channel difference requests. Peers and checkpoints stay in the encrypted session record. |
| calls/calls_instance.cpp and calls/calls_call.cpp | calls.rs tracks when incoming one-to-one requests appear and close. |
| mtproto/scheme/api.tl | [TL.tsv](TL.tsv) records 1,563 other types, 176 Update constructors and 867 RPC names. Names and constructor IDs match the pinned Grammers schema at layer 233. Binding-only entries have no explicit application consumer. A consumer label identifies source wiring only. |

Reproduce the comparison using Python 3.10 or newer and local checkouts of the two sources.

```sh
python3 crates/telegram/tools/schema.py "$MAWGRAM/Telegram/SourceFiles/mtproto/scheme/api.tl" "$GRAMMERS_TL_TYPES/tl/api.tl" --inventory crates/telegram/TL.tsv
cargo test --locked -p oblique-telegram
cargo clippy --locked --all-targets -p oblique-telegram -- -D warnings
```

## Integration contract

1. Only a trusted native account controller may construct a worker. Lease the profile exclusively, including among clones of an Arc. Commit records atomically with authenticated account and record labels. Keep the API identity in protected configuration. No user data, test profile or copied Qt credentials belong in the build.
2. Create Telegram with the active Scope. The worker starts offline. Only a deliberate Connect starts the pool. For a new account, explicitly select LoginQr or RequestCode. Render QrImage only while it remains current. Discard all images, pending user inputs and visible content on transition, lock or switch. Only a connection under repair keeps the chats, see [A lost connection](#net-02--a-lost-connection). Never log or capture a login screen. CancelLogin abandons the challenge. Disconnect stops the connection without revocation. Logout is a separate confirmed server action and refuses pending intents.
3. Use submit and poll_scoped with the active generation. Shutdown cancels the runtime even if the event channel fills. Join off the UI thread before slot reuse. Each worker owns a single-thread Tokio runtime, 32 command slots and 64 event slots. Incoming transport updates are bounded by Grammers. Only the worker submits RPCs. A selected SOCKS5 IP and port are mandatory for that connection. There is no automatic proxy discovery or direct fallback.
4. Once authorized, request `Dialogs { archived }` once per page. The worker tracks inbox and archive separately and resets both cursors on loss of authorization. The returned folder and `more` flag apply even to an empty page. The desktop requests the first page on opening each folder, then prefetches near the visible tail. Local search, duplicate-only pages and failed loads require an explicit continuation. History is oldest first within each page. Merge by account, peer and message. A deletion with no peer applies to non-channel IDs in that account only. Refresh server state on reconnect. Read must refer to the last actually visible message. Typing is for real typing activity only. Do not silently drop incoming deletions or reuse a screen from an earlier generation.
5. Each explicit Send stages an encrypted intent. The intent binds Telegram's silent and no_webpage flags to its original random_id, including on explicit retry. Earlier v1 intents default both to false. A scheduled text also persists an absolute UTC Unix second. Oblique checks its local 60-second minimum lead time and 30-day maximum before staging and again before each send, including retries. Expired entries stay visible for local removal. A scheduled acknowledgement confirms the request only. It never authorizes edits against regular history or creates a delivered message. Older readers reject pending intents with unknown options. The native composer includes its local draft revision. In one transaction the lease verifies the bound owner, stages the intent and removes the matching draft while preserving newer edits. This commit precedes both Pending and the send RPC. It never requests deletion of a Telegram cloud draft. Display Pending as a local echo. Only a matching reply or update confirms delivery. Retry and Abort are explicit commands and leave drafts alone. An Abort removes a local retry and cannot retract an accepted message. An uncertain delivery requires the user to check the conversation. Duplicate acknowledgement is a no-op. There is no automatic replay on restore, including after a timeout. Restore verifies Telegram's self user against both account records.
6. Capture the displayed text when the user starts Edit or confirms DeleteForMe. Pass the exact original as `expected`. Keep it out of saved drafts and logs. DeleteForMe affects that user's cloud history across devices. Require a separate confirmation that identifies the message and chat. No bulk deletion, channel deletion, revocation for other people or deletion of Saved Messages is available. Apply Event::Deleted as an eviction from the timeline, search results, reply and edit state, and affected previews. An edit that leaves only an empty message placeholder also requires eviction. Any other edit replaces the row, including one that turns a text into media or a protected message.
7. PinDialog and Archive take the desired state of one dialog. Set the new state only after DialogPinned or Archived. Remote updates may repeat a successful reply. Apply them idempotently and clear the old folder pin when switching folders. Refresh the server list to reconcile order.

## NET-02 and NET-04 · Commands across reconnections

The active screen and its single account worker count every Authorized
event in FIFO order. Each queued action carries the number observed by
the screen when submitted. When a connection is restored, stale requests
cannot stage a send, commit a change or log out the new connection.
Disconnect remains available. Send and read failures identify the original
peer and request. The actor drops other obsolete actions to avoid dismissing
newer dialogs. The [reconnect test](src/account/tests/cancel/reconnect.rs)
holds back the screen across a full restore, submits an old send, then
checks that only the fresh request creates an intent and reaches the wire.

## NET-02 · A lost connection

The worker tells two ends of an authorized connection apart. `Event::Repairing` means that it will try again without the person. `Auth(Offline)` means that nothing more happens by itself. It also follows `Repairing` when the attempts end or a person stops them. `Link` still tells when the next attempt comes. A rejected session never leads to `Repairing`.

After `Repairing` the window keeps the chats (`desktop/src/model/held.rs`). `Model::auth` is `Offline` meanwhile, so every rule which asks for an authorized account keeps its meaning. A second check in `App::submit` lets only `Connect`, `Disconnect` and `CancelLogin` through. Everything that waits for an answer ends at the break. A message on its way to the worker becomes a text in the editor again, unless the worker has stored it. There is no queue for sending offline. Timers and the idle lock go on. The clock of Telegram's time is corrected by the time of the computer, because it may stop while the computer sleeps.

After `Authorized` nothing of the last connection is trusted until this one has told it. A page of the list or an answer about single chats has to describe each chat again, the rights of a group first. Before that its messages are not requested, a group cannot be copied from, and a notification waits. A chat which the complete list no longer names goes. An open history keeps its rows until the pages of the new connection have covered them (`desktop/src/model/renewal.rs`). An old row can be read, but no action, reply or receipt uses it. A row which its page no longer names goes. Up to eight pages fill the gap by themselves, then a heading marks the hole. Closed histories load again when opened. If the difference is too long, `HistoryReset` empties the pane and loads it anew as before.

Synthetic tests cover all of this, among them breaks, answers, clicks and a lock in random order. The following needs a real network and an approved test account. Break the connection for 2 seconds, 30 seconds and 10 minutes with a private chat, a group and a busy channel open, once at the end and once in the middle of the history, and check:

- whether the worker notices the break at once or only after a timeout, and what the person sees until then
- which messages Telegram repeats after the return, above all for channels which were never opened
- whether more than 400 missed messages lead to the heading and the button, and whether paging goes on from there
- how long Telegram makes the client wait after several breaks in a row
- sleep and waking of the computer, and a change from Wi-Fi to cable
- a session ended from another device during the break. The chats have to go at the first answer
- a group which became protected, a chat which was deleted and a chat which was muted on the phone during the break
- a lock during the break and a return behind the lock

## NET-01 and MIG-05 · Native slot identity

The [session compatibility review](../../docs/reviews/session-compatibility.md)
distinguishes a new Telegram sign-in from reopening a native Oblique session.
The desktop passes an unlocked store to `Telegram::with_profile`. The
worker acquires the slot lease and validates the local binding, snapshot
and outbox before creating a transport. A fresh claim requires a consistent
owner roster, including signed-out slots. An unreadable owner in another
slot does not prevent restoring a correctly bound account. Known duplicates
are rejected. The login result and independent self-user lookup must agree
when both provide an identity. One database transaction verifies uniqueness
again and publishes the authenticated snapshot with its owner.

Only rejection of a restore permits a separate confirmed Reauthorize command
in that worker. The old snapshot remains in place until the same owner's
replacement is valid. A concurrent-use error, connection loss or malformed
vault cannot trigger that path. The outbox survives and is never replayed.
An accepted request at Telegram can outlive local cancellation or a failed
local commit. Review Devices from an authorized client. Oblique does not
automatically revoke remote authorizations.

## NET-04 and NET-05 mutation boundaries

The worker keeps up to 4,096 recent outgoing message keys and temporary text hashes. It clears them on loss of authorization and never writes them into the vault. They reject mismatched selections before the network call. For each accepted edit or deletion, it fetches one server message, checks the exact text, peer, message ID, author and content restrictions, then yields for cancellation before one write. Non-channel lookups and deletions have no peer argument in layer 233. This fresh check is essential even with a local selection. Deletion always uses `revoke = false`. Group edits need an explicit sender matching the session owner. Only known megagroups and gigagroups support channel-scoped edits in this path. Broadcast posts, forwarded, pinned, protected, paid, expiring, bot-mediated and media messages are outside this editing path. A message with a look from its author can be deleted, but not edited, because the new text would lose it. An edit of a text with a web page keeps the page and its place. As in MawGram, a text whose link has no page gets none, and one without a link can get one with its first link. The window does not show the page. If the author has chosen its address or size (`manual`, `force_*`), the text counts as one with a look and cannot be edited, because the request would lose the choice. If no link in the text leads to that site, the message is for reading only: a forward would carry something that nobody has seen here.

Telegram provides no conditional revision parameter here. A simultaneous change on another device between the read and write remains possible. Cancellation cannot retract a write already accepted by the server. Unknown results require a fresh lookup and an explicit user decision. The worker neither journals nor replays these actions. A matching edit update, one affected message, a successful pin result or a matching folder update confirms the corresponding action. These checks leave other devices' independent updates to the existing message-box path. Empty affected-message bookkeeping updates remove no rows.

The offline fixture in `src/account/tests/mutations.rs` inspects serialized requests, rejects unexpected calls and tests cancellation, stale selections, peer aliases, transition to restricted content, duplicate submissions, failed persistence, timeout, and incorrect or missing confirmations. The separate paging fixture in `src/account/tests/paging.rs` checks interleaved folder offsets, a pin-only slice, a denied continuation, repeat detection and 10,000 synthetic dialogs in 200 calls. Live interoperability, simultaneous device changes, pin order, custom folders, reactions, and full forwarding and scheduling coverage remain open.

A confirmed Forward is a single attributed text message, with its look, between two different ordinary direct chats. The worker checks both users and the exact source row within a 12-second preflight. It rejects protected, blocked, paid or expiring chats and replies with extra context. Cancelling during verification prevents the write. Once submitted, the forward cannot be retracted locally. No text fallback, outbox retry or payment is allowed. Only a matching random_id acknowledges the request. Check the destination after an uncertain result before confirming again. Scripted checks are in [forward.rs](src/account/tests/forward.rs).

## NET-05 · Links and formatting in a text

`src/entities.rs` turns the entities of a message into marks in bytes of its text. Telegram counts UTF-16 units, so a mark which begins or ends inside of a letter or is empty is dropped, never moved. One which is too long ends with the text. An own message leaves without its outer space, as in MawGram: Telegram drops it and counts the places in what is left. At most 1,000 marks are kept, with addresses of at most 4 KiB. Mentions, hashtags, commands, phone numbers, bank cards and custom emoji bring no mark and look like plain text. `TextKind::Formatted` tells an ordinary message with a look of its author from a plain one. Links which Telegram finds by itself do not count, because it finds them again after an edit.

The words of a spoiler reach the window, which covers them. `Message::uncovered` and `preview` replace them for every place where nobody can ask to see them. The answer to an own message brings its marks, if its text is the same as the one that was sent.

Nothing in a message opens by itself. The window (`desktop/src/web.rs`) accepts only `http`, `https` and simple e-mail addresses, encodes them, and hands them to the system after a click: `ShellExecuteW` on Windows, which refuses anything but an encoded address once more, `/usr/bin/open` on macOS and `xdg-open` elsewhere. An address behind other words, with a login, or with foreign letters in an otherwise Latin name is shown first. The offline stand and the tests start no program. The browsers of real systems remain unverified.

## NET-06 and NET-07 · Explicit text document download

The native timeline offers a save action for an ordinary text document in a direct user dialog. The first path supports one nonempty UTF-8 file up to 256 KiB, MIME type `text/plain`, a simple `.txt` filename and the current home DC. Only a deliberate selection opens the native destination picker. The suggested name is local. A remote filename, URI, file reference or access hash can never supply a destination. No restore, search, read-through receipt or unsolicited update starts a transfer.

The current connection tracks up to 2,048 opaque observed document revisions. One bounded queued command checks the active owner, the selected revision, `users.getFullUser` protections on both sides and a fresh peer-bound `messages.getMessages` result. It requests one `upload.getFile` block using the fresh reference and repeats the privacy and message checks before returning bytes. Export RPC replies must round-trip through the pinned TL schema with no lost flags. Forwarded, paid, restricted, expiring, deleted or changed files, special media, redirects and stale selections fail closed. The complete operation has a 15-second transport deadline. No implicit replay, external URLs, CDN redirect, DC migration or authorization transfer is supported.

The desktop checks the active account generation and displayed revision on completion. The text-only export worker enforces a new local destination, checks the staged file, and checks continued consent before publication. Cancellation or an authorization change cannot undo a completed publication. Telegram offers no transaction tying the final server check to a later filesystem write. A simultaneous remote change remains possible. Live interoperability, platform picker behavior, concurrent message fairness, resumable transfers, file hashes, CDN integrity, other media and uploads remain open. Offline fixtures in `src/account/tests/documents.rs` and `../migration/src/attachment.rs` exercise scripted TL exchanges and synthetic local files only.

## NET-06 and NET-07 · Photographs in the history

The window names the photographs on the screen (`Telegram::want`), and a queue beside the commands of the account loads them (`src/picture/lane.rs`). The list replaces the last one, so nothing further is requested for a photograph which has been scrolled away. A request on its way keeps its place, because its answer still comes. After ten seconds without one it is taken for lost. The requests use the connection of the account and go to its home data centre only. A photograph kept elsewhere is not requested: that needs a transferred authorization, which is still ruled out. All answers come through this one connection, so a command can wait for the parts on their way, which are never more than two. Trouble with a picture never ends the connection. If the server refuses the session for a picture, the account asks for missed updates at once, at most once a minute, and the answer to that decides. In a quiet account nothing else would ask for up to 15 minutes.

A message gives the address, the file reference and the list of files. These stay inside `Picture` without `Debug`, and the window can neither read nor change them. Only messages whose photograph may be shown bring one, so no further check is made before loading: nothing is written to a disk, and the text below the picture was admitted by the same rules. The queue loads at most two files at a time and at most four that the window has not taken yet. A part has 32 KiB until one has come within a second, then 128 KiB, and 32 KiB again after one that took more than five seconds. With 64 kbit/s two large parts would take longer than an answer may. A file is JPEG, at most 512 KiB and 1280 points a side. Its length and first bytes must be what the message said. As in MawGram, the type that the server names is not looked at. An expired reference is renewed once by reading the message again, which must still show the same photograph openly. A demanded wait for files stops the queue and a running download of a document at once, and it is remembered for the account. During more than five seconds of it the window hears that the photograph comes later. A wait for messages only stops the renewal. A CDN redirect ends the picture.

The window decodes one picture at a time on a thread of its own, scaled to its place on the screen. It keeps at most 8 MiB of files and 24 MiB of textures, drops a texture 30 seconds after it was last drawn (35 if it was on the last frame) and everything of a photograph whose last message has gone. Loading tells Telegram that this client has fetched the file. It is no read receipt. Whether it is seen elsewhere is unverified. Scripted checks are in `src/account/tests/pictures.rs`. Live data centres, reference lifetimes, waits and speed remain unverified.

## NET-08 · Incoming call notices only

A fresh `updatePhoneCall` request addressed to the verified owner can show one anonymous voice or video notice in Chats. The UI explains that calls are unavailable. It receives only a video flag and expiry deadlines. It shows no caller identity, controls, sound or system notification. A matching accepted, established, discarded or empty update removes the notice without claiming how the call ended. A waiting update alone cannot open it. An unrelated call cannot displace a visible notice. Account or generation changes and loss of authorization clear the view.

The display cap is 30 seconds from the request timestamp, checked against the local clock. Future and stale requests are ignored. A clock mismatch can suppress a valid notice. Duplicate suppression covers at most 64 call IDs in memory per authorized connection. New notices stop at that bound until a 30-second quiet interval. The list is discarded at the next observation after that interval or at connection teardown. A fresh request replayed after reconnection may appear again. There is no persisted call history.

The worker sends no call RPCs and ignores signaling payloads. Starting, answering, rejecting, transferring or joining calls, media negotiation, device permissions, audio, video, group calls and screen sharing remain unsupported. `src/account/tests/calls.rs` and `../desktop/src/chats/calls.rs` exercise synthetic updates and the native view. Real delivery and media require separate, explicitly authorized tests.

## Boundaries and remaining gates

- No plaintext fallback, credential discovery, tdata parsing or migration of authorization. A new connection uses official sign-in. Compatibility without reauthentication is unproved. Never share one authorization between processes.
- Direct RPC replies reject oversize bodies, trailing bytes and decode errors. Session and outbox snapshots are each capped at 8 MiB. The command/error boundary suppresses private data and worker tracing. Sensitive command fields and temporary buffers are cleared on drop where controllable. Third-party copies, native crash dumps, recursive TL types, decompression limits and library panic paths still require independent review.
- A dirty checkpoint is coalesced over three seconds and persisted on explicit disconnect. A crash may replay recent updates. Cloud message bodies are not persisted in this adapter. Full offline history, transactional message storage with the checkpoint, offline composition, and complete update handling are open.
- Every message except a deleted placeholder has a row (`src/content.rs`). Ordinary text and the limited document subset above keep their actions. Media and service messages are one line that names the kind. Nothing is downloaded for it, except for a photograph (above). Protected text and text with an auto-delete timer are shown for reading, with `Extra::protected` and `Extra::expires` for the window to enforce. The strict text check still rejects both for editing, deletion, forwarding and snapshots. One-time media, paid media, stories and messages with a restriction reason are a neutral line without their caption. If two copies of a message in one packet, history page, search answer or dialog page disagree, all copies get the limits of both before anything reads them. For a private message this includes an edit that still waits for an earlier update. A restriction reason closes a message only if it is for every platform and is not "sensitive". A private chat can forbid sharing as a whole (`src/sharing.rs`). The worker learns it from the service line and from the full record of the person and reports it as `Event::Sharing`. It does not ask for that record only to learn this. Views for other media are still missing. Login requiring payment, email setup, account creation or recovery is unsupported. Sponsored-message placement and view reporting, account status, general attachments, plugins, advanced actions, media and calls require separate integration. Do not promote this worker to production while these gates remain open.
- Synthetic tests use a private fixture endpoint with an in-memory test vault or the encrypted Oblique store. The fixture transport is compiled only under cfg(test). Tests cover authorization transitions, account binding, QR expiry, dialog/history projection, stale generations, persisted throttling, interrupted sends, duplicates, gaps and malformed responses. Live test credentials and authorization require separate owner consent and an isolated environment. Delivery outside Telegram's deduplication window requires manual confirmation. Telegram cloud chats lack end-to-end encryption.
