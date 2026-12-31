# Specification: A. title, description, default permissions; B. creating a channel or supergroup

This is a reading of the reference, not an implementation: nothing here was built or tried against Telegram.
Sources: MawGram 0.7.0 `005e8da8`, Rust branch `claude-review/group-create` at `58e9058`. Chapter IDs: OB-GROUP-EDIT-01 (A), OB-CHANNEL-CREATE-01 (B).
Paths are under `Telegram/SourceFiles/`. Short names used below:
`info` = boxes/peers/edit_peer_info_box.cpp, `perm` = boxes/peers/edit_peer_permissions_box.cpp, `add` = boxes/add_contact_box.cpp,
`chan` = data/data_channel.cpp, `chat` = data/data_chat.cpp, `sess` = data/data_session.cpp, `tl` = mtproto/scheme/api.tl,
`lang` = Telegram/Resources/langs/lang.strings. lib_ui is an empty submodule in the reference; its files were read at the pinned public commit 71a6895.
**[NC]** = not confirmed: the client source does not show it (mostly server behaviour).
**The language files contain no Russian text** (it comes from the cloud pack). English is quoted; the Russian wording is my proposal.

# A. Title, description, default permissions
## A1. Requests
**0. Fresh read, always first.** MawGram opens the editor only after the full record arrives (window/window_session_controller.cpp:2134, 1854).
If that read fails, the box never opens and nothing is said. Do the read, but report its failure.
- basic group: `messages.getFullChat{chat_id}` (tl:2632), answer `chatFull.about` (tl:111)
- supergroup, forum, channel: `channels.getFullChannel{channel}` (tl:2938), answer `channelFull.about` (tl:112)
- The same answer has `chats[]` (tl:304) with the full chat object (tl:104, 106): title, role, default rights, username, and `version` for a basic group.
  One read therefore gives the whole baseline. `channelFull.pts` must not move the update box: it is newer than the updates received so far.

**1. Title.** Skipped if equal to the current name.

| kind | request | fields |
|---|---|---|
| basic group | `messages.editChatTitle` (tl:2633, info:2706) | `chat_id` bare id, `title` |
| supergroup, forum, channel | `channels.editTitle` (tl:2941, info:2699) | `channel` InputChannel with access hash, `title` |

Success: `Updates`. `CHAT_NOT_MODIFIED` and `CHAT_TITLE_NOT_MODIFIED` are success too (info:2677-2678).
`NO_CHAT_TITLE`: red field, scroll to it, no text (info:2690). Any other error: red field and a toast with the raw error name.  
**2. Description.** `messages.editChatAbout{peer: InputPeer, about}` for **all** kinds (tl:2716, info:2782). There is no channels.* variant.
Skipped if equal to the current text. An empty string is allowed and erases the description.
Success: `Bool`; MawGram ignores its value and sets the text locally. In Rust treat `boolFalse` as refused.
`CHAT_ABOUT_NOT_MODIFIED` is success (info:2789). Telegram also documents `CHAT_NOT_MODIFIED` for this method (core.telegram.org/method/messages.editChatAbout), which MawGram has no branch for: treat it the same way. Any other error: red field and a raw toast.  
**3. Default permissions.** `messages.editChatDefaultBannedRights{peer: InputPeer, banned_rights}` for basic group and supergroup (tl:2717, info:260-291).
Success: `Updates`. `CHAT_NOT_MODIFIED` is success (info:277). **Every other error is silently ignored**: do not copy that.
`chatBannedRights` (tl:1306): a set flag means **forbidden**. The screen shows the opposite (checked = allowed). `until_date` = 0.  
**Order.** One Save runs strictly in sequence: usernames, linked chat, title, description, history visibility, forum and so on (info:2469-2493).
An error clears the rest of the queue (info:2507), but what was already saved stays saved. The permissions are a separate box with its own Save.  
**Lengths.** Title 128, description 255 (boxes/peers/edit_peer_common.h; info:749, 858). The field cuts the text while typing.
It counts Qt positions (UTF-16 units; an emoji object may count as 1 [NC]). What the server counts: [NC].
Rust already uses 128 `chars()` for titles (`group_create.rs:27`). Use the same rule: 255 `chars()`; a server refusal stays a refusal.  
**Trimming.** Editor: plain `trimmed()` on both fields, nothing else (info:2379, 2393). Empty title: red field, nothing sent.
In Rust use `group_title()` (`group_create.rs:82`) for the title. The description needs a sibling that **keeps `\n`**, because `group_title()` turns it into a space.
Always compare the cleaned baseline with the cleaned input. Otherwise an untouched old title with a double space or tab would count as "changed".  
**Known only from public documentation [NC]:** CHAT_ADMIN_REQUIRED, CHAT_WRITE_FORBIDDEN, CHANNEL_PRIVATE, CHAT_ABOUT_TOO_LONG, BANNED_RIGHTS_INVALID. MawGram has no branch for them here.

## A2. When it is offered
Menu "Manage group" / "Manage Channel" (window/window_peer_menu.cpp:1345, lang:1984-1985), condition `Available()` info:3247-3274.

| chat | title and description (`canEditInformation`) | default permissions (`canEditPermissions`) |
|---|---|---|
| basic group (chat:71-78) | member, and not restricted in `change_info` (rule below) | member, and creator or admin with `ban_users` |
| supergroup, forum (chan:795-805) | not restricted in `change_info` | creator or admin with `ban_users` |
| gigagroup | not restricted in `change_info` | never |
| channel (broadcast) | creator or admin with `change_info` | never |
| community | own box with other rules (boxes/peers/manage_community_box.cpp:53-88): **leave out** | leave out |
| monoforum (info:3247-3274); left, forbidden, deactivated | never | never |
| migrated basic group | the box silently uses the new supergroup (`migrateToOrMe`, info ~3125) | same |

**"Not restricted in change_info"** (data/data_peer.cpp:1852-1907), in this order:
1. creator, or admin **with** `change_info`: allowed
2. default rights forbid `change_info`, **or the group is public**: forbidden (boosts can lift it, leave that out)
3. personal restriction forbids `change_info`: forbidden (channels and supergroups only)
4. otherwise allowed. So **an ordinary member of a private group may rename it** if the owner has not forbidden that.

An admin without `change_info` follows rules 2-4 like a member.
Public = active username or location (data/data_channel.h:355; sess:1135-1148). Location comes only from `channelFull` (chan:1392).
For channel peers MawGram does not check membership here. Rust should offer the action only for `GroupInfo::Active`.
**Rust gap:** `GroupDetails` has no "public" flag. Without it the edit would be offered to ordinary members of public groups, where MawGram hides it.

## A3. What comes later through updates

| fact | how MawGram learns it | Rust today |
|---|---|---|
| title | chat object in any answer or update (sess:1135); basic group also `messageActionChatEditTitle` (history/history.cpp:1487) | **not carried** after the first load: `Event::Groups` replaces only `dialog.group` (`desktop/src/model.rs:1302`) |
| description | only `chatFull` / `channelFull` (chat:537, chan:1422) | **not carried, nobody reads it.** No update has the text |
| default rights | `updateChatDefaultBannedRights` (tl:390, api/api_updates.cpp:2137, sess:5422) and every full chat object | **carried**: `GroupDetails.defaults` (`groups.rs:125`), with a trap, see below |
| own role, membership | `updateChannel`, participant updates | carried: `groups/updates.rs:17` |

- **Trap:** `groups/updates.rs` knows `updateChatDefaultBannedRights` but ignores the rights inside it. It takes the chat object from the same batch.
  If there is none (how often the server does that: [NC]), the group becomes `Partial` (line 136): role, rights and preview disappear until reload.
  Apply the update's own rights to an `Active` group instead.
- For a basic group the update has a `version`. MawGram ignores older ones and reloads on a gap (chat:191, 471-481). Rust stores no version.
  Grammers applies this update in any order (it has no pts), so an older update could undo a newer value. Keep `version` in `groups::Loaded`. For a supergroup the version is not checked (chan:1323).
- **The answer to a request with `Updates` also arrives as a copy through the socket** (grammers-mtsender `sender.rs:330-385`). `Bool` (description) brings nothing:
  after a confirmed change the worker itself must emit the new description.
- Service rows: "{from} changed group name to «{title}»" (lang:2589), for channels "Channel name was changed to «{title}»" (lang:2590).
  Whether the server creates one for every title change: [NC].

## A4. Risks
**Silent migration of a basic group.** `messages.migrateChat` (apiwrap.cpp:1394, tl:2662) turns the group into a supergroup for everybody, for good.
MawGram calls it from the same screens **without asking**:
- permissions box: slow mode, "Do not restrict boosters" or paid messages not zero in a basic group (info:438). The slow mode and booster sliders are shown to its creator.
- edit box: username (info:2569), history for new members (info:2813), forum toggle (info:2894)

The three requests of this chapter do not migrate anything in client code. Whether the server ever does so: [NC].
First version: never send `migrateChat`, and show no control that would need it.
If the answer or the fresh read shows `migrated_to`, stop, say so, and do not carry the edit over to the new supergroup.

**MawGram sends more than the user changed.** The permissions value is "everything without a checked box is forbidden" (perm:338-361, 1431-1453):
- not a forum: there is no "Create topics" box, so **every save forbids `manage_topics`** (noticed only if topics are turned on later)
- admin without pin, invite, change_info or topics right: these boxes are locked and unchecked (perm:376, 1188-1199), so **saving anything forbids them for all members**
- public group: `change_info` and `pin_messages` are always sent as forbidden (perm:1194-1197)
- `send_messages` and `send_media` are neither read nor written back, `until_date` becomes 0 (data/data_chat_participant_status.cpp:62-91, 147-177; info:260-275)

Rust: take the freshly read `ChatBannedRights`, change only the flags the person touched, send the rest as read.
Whether the server normalises or refuses `send_messages`/`send_media`: [NC].

**MawGram looks saved when it is not.** For a supergroup it sends four requests at once (rights, slow mode, boosts, paid messages), and the first success closes the box (info:394-447).
In a basic group an error leaves Save dead, because `*saving` is never reset. Send one request and show its own result.  
**Another device.** MawGram compares with the *current* name, not with the one shown at opening (info:2666). If someone renames the group while the box is open
and the person changes only the description, Save **puts the old title back**. Rust: keep a baseline, send only fields the person touched,
and if the current value is no longer the baseline, show both and ask.  
**Lost answer.** All three requests set a value: a repeat does no harm by itself and gives *_NOT_MODIFIED. A late repeat can overwrite a newer change from another device.
So do not repeat automatically. After `Unknown`: reconnect (a `Timeout` already closes the connection, `account.rs` run loop), read the full record again and compare:
equal to the wanted value = done; equal to the baseline = not visible yet, offer Save again; anything else = changed elsewhere, show it.  
**Typed errors (blocker).** `wire.rs:41-83` turns every 400/403/406 into `Failure::Denied`.
`CHAT_NOT_MODIFIED`, `CHAT_TITLE_NOT_MODIFIED`, `CHAT_ABOUT_NOT_MODIFIED` would be shown as a refusal although everything is fine.
Add a crate-internal `RpcFailure::NotModified` (like `SlowMode`). Its public form should remain `Denied`, so other commands do not change.  
**Undo.** Title, description and rights can be set back by hand. The service row and what members saw or sent meanwhile cannot.

## A5. Smallest useful version
**A-1, title and description** (basic group, supergroup, forum, gigagroup, channel):
1. `Command` "read card" {request, scope, peer, ticket} → {title, about, public, rights} from one full read. The peer must match, exactly one matching chat object, not `min`.
2. `Command` "edit card" {request, scope, peer, title: Option, about: Option, ticket}. `None` = not touched. Title first, then description.
   Check owner and ticket before **each** of the two requests. Stop after the first one that is not confirmed.
3. One outcome event with a result **per field**: `Done | Refused(Failure) | Unknown | NotSent`.
4. New event "title changed" for the chat list, used by the confirmed edit and by chat objects in accepted updates (never `min`). Update `targets.names` too.
5. Texts are `Zeroizing`, no `Debug` with content, limits checked in `validate`, `FailureScope` and the stale list as for `CreateGroup`.

**A-2, default permissions** (basic group, supergroup, forum): the same read, then one request with only the touched flags changed.
Keep MawGram's couplings (perm:302-336, 1503): stickers, GIFs, games and inline bots are one switch. Forbidding text also forbids link previews; allowing link previews also allows text.
Locks: rights the admin lacks, "You cannot change this permission." (lang:6717); `change_info` and pin in public groups,
"This permission is not available in public groups." (lang:6715); the same two in a linked discussion group (lang:6716). Never offer `view_messages`.
If the rights read do not match the baseline at Save time, show the difference first.

Labels (perm:75-121; lang): "What can members of this group do?" 6720 · "Send messages" 6809 · "Send media" 6810: Photos 6815, Video files 6816, Video messages 6821,
Music 6818, Voice messages 6820, Files 6819, "Stickers & GIFs" 6817, Embed links 6811, Polls 6813, Reactions 6812 · "Add members" 6814 ·
"Create topics" 6797 (forum only) · "Pin messages" 6795 · "Edit own tags" 6798 · "Change group info" 6791. Russian names exist in `desktop/src/chats/details.rs`.  
**Left out:** photo, username, invite links, slow mode, boosts, paid messages, history visibility, forum toggle, linked chat, signatures, personal exceptions,
communities, conversion to gigagroup (perm:1343, irreversible).

Proposed texts: «Изменение не подтверждено. Обновите сведения перед повтором.» · «Название изменено, описание — нет.» ·
«Сведения изменены на другом устройстве.» · «Группа преобразована в супергруппу. Откройте новый чат.»

**Synthetic tests** (pattern: `crates/telegram/src/account/tests/group_create.rs`, `desktop/src/model/new_group/tests.rs`):
- exact bytes of each request per kind; `editChatAbout` with an InputPeer for all three peer kinds; empty description is sent, empty title is not
- double click: one command, one request; Save during a pending Save does nothing
- lost answer after sending (timeout, disconnect, `Server`, undecodable answer) = `Unknown`; no second request; the re-read decides
- title confirmed, description refused or lost: the title stays shown as saved, the description draft stays
- all three *_NOT_MODIFIED = done; FloodWait = refused with the wait time, and the second field is `NotSent`
- another device: update with a new title or rights while the form is open; only the touched field is sent; conflict is shown
- update for default rights without a chat object keeps `Active` and the role; older `version` of a basic group is ignored
- account switch, lock, sign-out, reconnect: ticket revoked before the first and **between** the two requests; late answer does not enter another account
- socket copy before and after the outcome event: one title change, no jump back
- group migrated, left or forbidden between opening and Save: nothing is sent; right lost meanwhile: refused, form kept
- permissions: each single toggle changes exactly its flags; `manage_topics`, `send_messages`, `send_media`, locked flags survive unchanged
- the scripted transport fails the test on any `migrateChat`, `toggleSlowMode` or username request

# B. Creating a channel or a supergroup
## B1. Requests
**1. `channels.createChannel`** (tl:2939; add:846-867)

| field | value |
|---|---|
| `broadcast` / `megagroup` / `forum` | channel / supergroup and forum / forum only |
| `for_import`, `geo_point`, `address` | never set |
| `title`, `about` | cleaned texts; title not empty, `about` always present, may be `""` |
| `ttl_period` | supergroup only: the flag is always set, value = the account's default auto-delete period, 0 if none or not loaded |

Success: `updates` or `updatesCombined` whose **first** chat is a `channel` (add:871-893). Anything else is logged and the box closes without a word (add ~913).

**2. What MawGram then sends without asking** (add:893-953):
- photo upload, if one was chosen, then `channels.getFullChannel`
- if the record has no invite link: `messages.exportChatInvite` with no options (add:933-953, api/api_invite_links.cpp:76-103). **It creates a link nobody asked for**
- opens the "public or private" box, with **Public preselected**. On opening it sends `channels.checkUsername` with the name "preston" just to learn whether the public limit is reached (add:1061)

**3. Public name (optional step):** `channels.checkUsername` 200 ms after typing (add:1384-1389), then `channels.updateUsername` (add:1312). 5 to 32 characters, `[A-Za-z0-9_]`.
Errors (add:1443-1462): USERNAME_NOT_MODIFIED = success; USERNAME_INVALID "This link is invalid" (lang:2514); USERNAME_OCCUPIED "Sorry, this link is already occupied" (2515);
too short (2516), bad characters (2517); also USERNAME_PURCHASE_AVAILABLE, USERNAMES_UNAVAILABLE, CHANNEL_PUBLIC_GROUP_NA, CHANNELS_ADMIN_PUBLIC_TOO_MUCH.  
**4. People:** closing or skipping that box opens "add participants" (add ~1096). `createChannel` itself has no list of people.

**Errors of createChannel** (add:918-930):

| error | MawGram |
|---|---|
| `NO_CHAT_TITLE` / `USER_RESTRICTED` | red field / "Sorry, this action is unavailable." (lang:4917) |
| `CHANNELS_TOO_MUCH` | "Too Many Communities" / "You are a member of **{count}** groups and channels." / "Please leave some before joining a new one…" (lang:222-227) |
| anything else, including flood wait | **nothing is shown**; the button works again |

**Lengths:** 128 and 255 as in A (add:576, 593). **Cleaning** differs from A: `PrepareForSending` (add ~800; lib_ui text_entity.cpp:1903-1990, text.cpp:2436-2458):
`\r` removed; a tab becomes two spaces; controls (except `\n`) and U+2028-202D become a space; ends trimmed including U+200B.
`group_title()` is slightly stricter and is fine for the title. The description needs the variant with `\n` from A.
Do not copy MawGram's replacement of U+030A, U+0333, U+033F: it damages decomposed "å".

## B2. When it is offered
- Main menu, always, no rights check (window/window_main_menu.cpp:781-803): "New Group" (lang:2496) and "New Channel" (lang:2497). Hidden only by MawGram's own LiteGram setting. Limits are found out from the server's error.
- **There is no menu entry for a plain supergroup.** "New Group" always makes a *basic* group through `messages.createChat` (window/window_session_controller.cpp:3589-3595).
  The Megagroup type is used only for a channel's new discussion group (boxes/peers/edit_discussion_link_box.cpp:277), communities and bot requests.
  A "new supergroup" button in Oblique would be a **product decision**, not parity. The request is the same with another flag.
- Role and kind of chat do not matter: there is no chat yet. Migration cannot happen either, the result is a channel object from the start.

## B3. What comes later through updates
- Expected in the answer [NC]: `updateChannel` and `updateNewChannelMessage` with `messageActionChannelCreate` (tl:158), text "Channel created" (lang:2601).
- Title, kind, role, default rights: in the channel object, and `GroupInfo::project` handles them.
- Description: not in the answer. Known locally from the request; the server's version only from `getFullChannel` (needs A's read).
- Invite link: only `channelFull.exported_invite`. Rust has no projection for it. Username: only in the channel object, not projected.
- **Update box.** `group_create::accept` passes an empty `MessageBoxes::new()` (`group_create.rs:255`): right for a basic group, wrong here. A channel has its own pts.
  Pass the connection's real `boxes`, with `pts` taken from the creation message's update (`project_dialogs` registers it, `chats.rs:442`).
  Grammers makes the entry by itself when the socket copy arrives (message_box/mod.rs, `force_update_entry`), so tests may pass without it. But the copy can be dropped when its queue is full,
  and then changes up to the next update are lost without notice. After registering, the copy is skipped as a duplicate: the row must come from the answer. (Read in the library source, not run.)

## B4. Risks
- **Not idempotent.** The request has no random id. A repeat after a lost answer makes a **second** channel with the same name.
- **Undo** = `channels.deleteChannel` (tl:2948), destructive and not part of this version. MawGram deletes by itself only in the "must be public" mode (add:129).
- **Unknown result:** the channel may exist. It then appears by the socket copy or on the next dialogs page. There is no safe automatic check: titles are not unique.
  A hint is possible: a channel of which I am the creator, with the same title, `channel.date` after the press. Show it as a hint, never as proof.
- **A public name** is visible to everybody at once, and **an automatic invite link** is a way into a private channel. Never preselect Public, never create a link without a press.
- **`ttl_period`:** MawGram sends 0 or a stale value without telling the person. In version one leave the flag unset. What the server does then with the account's default timer: [NC].
- `CHANNELS_TOO_MUCH`, `USER_RESTRICTED`, `NO_CHAT_TITLE` all arrive as `Denied` (`wire.rs:41`). At least the limit needs its own type, otherwise the person cannot know what to do.

## B5. Smallest useful version
A private channel with title and optional description. One command, one request:
- `Command::CreateChannel {request, scope, kind, title, about, ticket}`; `kind` = Broadcast, or Supergroup if the owner wants that button
- before sending: owner, ticket, cleaned texts equal to the given ones. After sending only a definite refusal means "not created" (`group_create.rs:71, 173`)
- accept: exactly one `channel` object, `creator`, not `min`, not `left`, the requested kind; one creation message with the same peer; own row in the list below the pins (`insert_group`)
- afterwards the open chat says: private, no link yet. Texts as for a group: «Создание канала не подтверждено. Перед повтором проверьте список чатов.» · «Достигнут предел числа групп и каналов.»  
**Left out:** photo, public name, invite link, adding people, auto-delete, forum, discussion group, community, deletion.

**Synthetic tests:**
- exact flags per kind; `ttl_period`, `geo_point`, `for_import` never set; empty description is `""`
- double click and Enter + click: one request
- lost answer in all variants = `Unknown`, a warning that survives reconnect, no automatic repeat; a late receipt inserts the row once
- answer with two channels, a basic group, a wrong kind, `min`, not creator, no creation message: `Unknown`, never "refused"
- `boxes` has the channel's pts after success; the socket copy before, after or never: one row, one message, next update applies without a gap
- another device: the channel is already in the list from a page, or was renamed or deleted, before the late answer
- account switch, lock, sign-out before sending (nothing sent) and after (unsure, nothing shown in the other account)
- limit, restricted account, flood wait: each with its own text; the draft stays
- texts are wiped on drop and absent from `Debug`; the transport fails on `exportChatInvite`, `checkUsername`, `updateUsername`

# Which first
**A first, in the order A-1, A-2, then B.**

| | A | B |
|---|---|---|
| lost answer | read again and compare | cannot be proved, a repeat duplicates |
| undo | set the old value | only deletion |
| shared files | `wire.rs`, `groups*`, `details.rs`, new modules | `group_create.rs`, `new_group.rs`, both being edited now |
| gives the other | full read, description cleaning, title event, typed errors | nothing A needs |

B is less code once group creation is merged, but before that it collides with it. If one small step should go in alone, take from A:
`RpcFailure::NotModified`, the title event, and the fix for `updateChatDefaultBannedRights` without a chat object. The last two improve the client without any new button.

**Before starting** (AGENTS.md): claim an ID and the paths in docs/OBLIQUE_AGENT_BRIDGE.md; add the new modules to `crates/telegram/tools/schema.py` ROUTES and update TL.tsv;
PARITY_MATRIX.tsv rows: createChannel 973, editTitle 982, getFullChannel 988, editChatAbout 1139, editChatDefaultBannedRights 1142, editChatTitle 1145, getFullChat 1192.
Coordinate `groups/updates.rs` and `details.rs` with pull request 56 (removing members), which probably touches the same places [NC].
