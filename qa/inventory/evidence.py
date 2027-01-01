"""Attach reproducible implementation pointers without accepting entire features."""
from source import require


def progress(features, project):
    entries = {row[0]: row for row in features}
    seen = set()

    def record(ids, path, note):
        require((project / path).is_file(), "Missing evidence " + path)
        for key in ids.split():
            require(key in entries and key not in seen, "Missing or duplicate evidence ID " + key)
            seen.add(key)
            row = entries[key]
            if row[10] == "НЕ НАЧАТО":
                row[10] = "В РАБОТЕ"
            require(row[10] in ("В РАБОТЕ", "ЗАБЛОКИРОВАНО"), "Review treatment of " + key)
            point = path + " — " + note
            row[12] = point if row[12] == "-" else row[12] + " / " + point

    record("CFG.maw_studio_bg_style CFG.maw_studio_bg_fps CFG.maw_studio_bg_res MOD.maw_studio_bg",
           "crates/wallpaper/README.md", "6 GL effects, Mesa stand only, no matched hardware")
    record("KEY.account1 KEY.account2 KEY.account3 KEY.account4 KEY.account5 KEY.account6",
           "crates/desktop/src/app/account_keys.rs",
           "optional in-window display positions 1 through 9 including the seventh, native input verification open")
    record("KEY.pinned_chat1 KEY.pinned_chat2 KEY.pinned_chat3 KEY.pinned_chat4 "
           "KEY.pinned_chat5 KEY.pinned_chat6 KEY.pinned_chat7 KEY.pinned_chat8",
           "crates/desktop/src/chat_keys.rs",
           "visible pinned positions in the filtered folder outside editors, native parity pending")
    record("KEY.next_folder KEY.previous_folder", "crates/desktop/src/chat_keys.rs",
           "the tab beside the open one, both ends, a text keeps its keys, synthetic frames")
    record("KEY.message_silently KEY.toggle_webpage_preview",
           "crates/desktop/src/chat_keys.rs",
           "focused composer, guarded confirmation and scripted retries, live delivery unverified")
    record("KEY.show_archive KEY.all_chats KEY.search",
           "docs/CHAT_KEYS.md",
           "folder navigation outside editors and focused message search pages, native parity pending")
    record("KEY.media_play KEY.media_pause KEY.media_stop KEY.media_playpause KEY.media_next KEY.media_previous",
           "crates/media/src/ui.rs",
           "full player only, local queue with mock audio, device checks pending")
    record("CFG.maw_avatar_shape CFG.maw_avatar_rotate", "crates/desktop/src/avatar.rs",
           "9 meshes, local rendering tests")
    record("""CFG.maw_glass CFG.maw_glass_radius CFG.maw_glass_bubble_opacity CFG.maw_glass_opacity
           CFG.maw_accent_color CFG.maw_base_md3 CFG.maw_quick_bar_enabled CFG.maw_quick_bar_show_names
           CFG.maw_rail_compact CFG.maw_hide_chatlist_avatars CFG.time_with_seconds
           CFG.md3_rounded_selection CFG.maw_opt_static_md3e CFG.maw_anim_hover""",
           "crates/desktop/src/wizard.rs", "preferences to UI, no paired native comparison")
    record("CFG.maw_anim_enabled CFG.maw_anim_intensity CFG.maw_anim_speed CFG.maw_glass_border",
           "crates/desktop/src/theme.rs", "local motion policy and optional glass border, device parity pending")
    record("CFG.maw_anim_fps", "crates/desktop/src/theme/cadence.rs",
           "one shared rotation and hover timer per pass, refresh-aware delay, device timing unverified")
    record("CFG.chars_counter CFG.edited_icon", "crates/desktop/src/chats.rs",
           "composer and edit markers, sparse settings restore, device parity pending")
    record("CFG.remove_message_tail", "crates/desktop/src/chats/bubbles.rs",
           "corners and tails by author, topic and time in every chat, device parity pending")
    record("CFG.exd_shot_theme CFG.exd_shot_background CFG.exd_shot_hide_date",
           "crates/desktop/src/chats/shot.rs",
           "choices kept between snapshots, import, export and undo, two palettes for five themes")
    record("CFG.streamer_mode CFG.streamer_full CFG.streamer_everywhere",
           "crates/desktop/src/streamer.rs",
           "chat list, open chat, search, details and dialogs in synthetic frames, no exceptions for single chats")
    record(" ".join(f"CFG.streamer_{kind}_{part}" for kind in ("private", "bots", "groups", "channels")
                    for part in ("avatar", "name", "text")),
           "crates/desktop/src/streamer.rs",
           "import, export and undo, a person and a bot are not told apart yet")
    record("CFG.streamer_capture", "crates/desktop/src/streamer.rs",
           "window protection command only, both modes act alike, real recordings unverified")
    record("CFG.md3_expressive", "crates/desktop/src/theme.rs",
           "spring motion at the smooth level, curves compared with maw_motion.h, device timing unverified")
    record("CFG.maw_opt_pause_bg CFG.maw_opt_lite_glass", "crates/wallpaper/src/settings.rs",
           "focus pause and limits of the animated wallpaper, GPU measurements pending")
    record("CFG.avatar_corners CFG.name_accent CFG.disable_number_rounding",
           "crates/desktop/src/appearance/list.rs",
           "avatar radius, title accent and exact unread count, synthetic frames, restore and undo")
    record("CFG.folder_counter", "crates/desktop/src/folder_view.rs",
           "numbers of unread chats on the folder tabs, synthetic frames, device parity pending")
    record("CFG.hide_all_chats", "crates/desktop/src/model/folders.rs",
           "the first folder opens instead, the archive stays reachable, synthetic frames")
    record("CFG.double_click_incoming CFG.double_click_outgoing", "crates/desktop/src/chats/double_click.rs",
           "forwarding of any kind requires confirmation, reactions unavailable")
    record("CFG.maw_glass_unified_bg", "crates/desktop/src/chats.rs",
           "mode and unified-background gating of Studio wallpaper, paired GPU measurements pending")
    record("MOD.exd_md3 MOD.maw_glass PAGE.Appearance", "crates/desktop/src/theme.rs",
           "4 modes, synthetic light and dark frames")
    record("UI.split-third UI.split-quick MOD.maw_quick_chats_bar MOD.maw_side_rail",
           "crates/desktop/src/chats.rs", "split and single synthetic conversations")
    record("MOD.exd_message_shot", "crates/desktop/src/chats/shot.rs",
           "direct plain text preview and separately rechecked copy, export and native review pending")
    record("MOD.extera_full_player", "crates/media/README.md", "local audio only")
    record("MOD.extera_config MOD.exd_settings_sync", "crates/migration/README.md",
           "typed settings import, no network sync")
    record("MOD.extera_plugins PAGE.Plugins", "crates/plugins/README.md",
           "read-only declarations and opt-in quarantine, execution blocked")
    record("MOD.extera_update PAGE.Updates", "crates/desktop/src/updates.rs",
           "offline verifier, no owner pins or installation")
    record("RPC.api.auth.signIn RPC.api.auth.sendCode RPC.api.auth.cancelCode "
           "RPC.api.auth.importLoginToken RPC.api.auth.exportLoginToken RPC.api.users.getUsers "
           "RPC.api.updates.getState", "crates/telegram/src/auth.rs", "offline inspection only")
    record("RPC.api.messages.getDialogs RPC.api.messages.getHistory RPC.api.messages.search "
           "RPC.api.messages.readHistory RPC.api.channels.readHistory RPC.api.messages.sendMessage "
           "RPC.api.messages.setTyping",
           "crates/telegram/src/chats.rs", "transport code, no live acceptance")
    record("RPC.api.channels.getMessages RPC.api.messages.getMessages RPC.api.messages.editMessage "
           "RPC.api.messages.toggleDialogPin RPC.api.folders.editPeerFolders",
           "crates/telegram/src/actions.rs", "synthetic action checks, no live acceptance")
    record("CFG.md3", "crates/desktop/src/wizard.rs", "local style resolution")
    record("CFG.maw_rail_items CFG.maw_rail_bottom_items CFG.maw_rail_nav_pos CFG.maw_rail_show_theme",
           "crates/desktop/src/navigation.rs", "ordered compatible shortcuts, app defaults and native undo")
    record("RPC.api.account.getNotifySettings", "crates/telegram/src/notify_defaults.rs",
           "account-wide mute settings and sound for chats without their own, scripted replies only")
    record("RPC.api.account.updateNotifySettings", "crates/telegram/src/mute_change.rs",
           "mute period of one chat with its other settings kept, scripted replies, no live acceptance")
    record("Core.desktopNotify Core.soundNotify Core.notifyView", "crates/desktop/src/notification_policy.rs",
           "own choices with the same defaults, one notification for each chat, native look unverified")
    record("Core.nativeNotifications Core.flashBounceNotify", "crates/windows-shell/src/desktop/toasts.rs",
           "Windows notifications and the flashing button, always on, no hardware check")
    record("Core.workMode Core.closeBehavior", "crates/desktop/src/app/desktop.rs",
           "window and tray together, the close button hides or quits, Windows only")
    record("Core.includeMutedCounter", "crates/desktop/src/model/notices.rs",
           "number for all chats outside the archive, read page by page, muted chats optional")
    record("RPC.api.messages.markDialogUnread", "crates/telegram/src/unread_change.rs",
           "manual unread mark of one chat, counters untouched, scripted replies, no live acceptance")
    record("RPC.api.messages.getChats RPC.api.channels.getChannels",
           "crates/telegram/src/account/chat_removal.rs",
           "fresh role and state of one group before it is left, scripted replies only")
    record("RPC.api.messages.deleteChatUser RPC.api.channels.leaveChannel",
           "crates/telegram/src/account/chat_removal.rs",
           "own membership only after a confirmation, owners refused, scripted replies, no live acceptance")
    record("RPC.api.messages.deleteHistory", "crates/telegram/src/account/chat_removal.rs",
           "one private chat for this account only after a confirmation, scripted replies, no live acceptance")
    record("RPC.api.help.getConfig", "crates/telegram/src/account/message_delete.rs",
           "limits for deleting on both sides, once for each connection, also the clock of a QR login in "
           "crates/telegram/src/auth.rs, scripted replies only")
    record("RPC.api.messages.deleteMessages RPC.api.channels.deleteMessages",
           "crates/telegram/src/account/message_delete.rs",
           "up to a hundred messages after one offer and one confirmation, one at a time in "
           "crates/desktop/src/chats/deletion.rs, scripted replies, no live acceptance")
    record("RPC.api.contacts.getContacts", "crates/telegram/src/contacts.rs",
           "read-only list in memory, search and opening a chat, scripted replies, no live acceptance")
    record("RPC.api.contacts.resolveUsername", "crates/telegram/src/people_search.rs",
           "one exact name on request, people and bots can be opened, scripted replies, no live acceptance")
    record("RPC.api.messages.searchGlobal", "crates/telegram/src/global_search.rs",
           "messages of all chats in pages of 50 with titles and authors, denial, a demanded wait, cancellation and retry on scripted replies, no live acceptance")
    record("RPC.api.contacts.addContact RPC.api.contacts.deleteContacts",
           "crates/telegram/src/contact_edit.rs",
           "one confirmed person at a time, no note or phone number, scripted replies, no live acceptance")
    record("RPC.api.messages.getPeerDialogs", "crates/telegram/src/peer_dialog.rs",
           "one private chat opened from contacts or a name search, chats of a folder, those with news below the loaded pages and facts about loaded ones in batches of up to 100, scripted replies, no live acceptance")
    record("RPC.api.messages.getDialogFilters", "crates/telegram/src/folder_projection.rs",
           "folders and shared folders as read-only tabs of the chat list, scripted replies, no live acceptance")
    record("RPC.api.messages.createChat", "crates/telegram/src/group_create.rs",
           "one ordinary group of contacts, no timer or photo, scripted replies, no live acceptance")
    record("RPC.api.channels.createChannel", "crates/telegram/src/channel_create.rs",
           "one private channel with a title and description, no photo, link or public name, scripted replies, no live acceptance")
    record("RPC.api.messages.addChatUser RPC.api.channels.inviteToChannel", "crates/telegram/src/group_invite.rs",
           "contacts added to a group after a confirmation, no invitation links, scripted replies, no live acceptance")
    record("RPC.api.messages.forwardMessages", "crates/telegram/src/forward.rs",
           "up to 100 messages of one chat after a fresh check of the messages and both chats, "
           "stored until Telegram confirms each one, the window offers one message of any kind "
           "or one album for every loaded chat, scripted replies only")
    record("RPC.api.channels.exportMessageLink", "crates/telegram/src/message_link.rs",
           "one request for one press, checked before the clipboard, no threads or comments, scripted replies only")
    record("RPC.api.upload.getFile", "crates/telegram/src/documents.rs",
           "explicit UTF-8 saves or PNG and JPEG previews up to 256 KiB, no CDN or resume, "
           "photographs and small pictures of chats on the screen from any known data centre in "
           "crates/telegram/src/picture/lane.rs, scripted replies, no live acceptance")
    record("RPC.api.users.getFullUser", "crates/telegram/src/documents.rs",
           "direct chat protection checks for documents, message snapshots and forwarding, contact changes, synthetic replies, "
           "read-only details of the open chat in crates/telegram/src/profile.rs")
    record("RPC.api.messages.getFullChat RPC.api.channels.getFullChannel", "crates/telegram/src/profile.rs",
           "read-only details of the open chat, one request once they stay open, rights before a forward, scripted replies, "
           "no live acceptance")
    record("RPC.api.updates.getDifference RPC.api.updates.getChannelDifference",
           "crates/telegram/src/account.rs", "gap recovery requests, live synchronization unverified")
    record("RPC.api.auth.logOut", "crates/telegram/src/account.rs",
           "explicit logout, also in the other data centres where pictures were loaded, live verification pending")
    record("RPC.api.auth.exportAuthorization RPC.api.auth.importAuthorization", "crates/telegram/src/guest.rs",
           "one signed-in connection to each data centre which keeps a picture on the screen, at most three imports "
           "a day in each, never an authorization of MawGram, scripted replies, no live acceptance")
    record("RPC.api.account.getPassword RPC.api.auth.checkPassword", "crates/telegram/src/wire.rs",
           "delegated sign-in flow, no live account verification")
    record("MOD.maw_presets_store", "crates/migration/src/lib.rs", "local explicit-only import and reviewed undo")
    record("Core.sendSubmitWay", "crates/desktop/src/chat_keys/enter.rs",
           "Enter or Ctrl+Enter, existing profiles keep Ctrl+Enter, no import, native input methods unverified")
    record("Core.autoLock", "crates/desktop/src/app/idle_lock.rs",
           "four times, off by default, ends the connection, input in this window only, no custom time, no import, real sleep unverified")
    record("CFG.exd_paste_guard MOD.exd_safety", "crates/desktop/src/paste_guard.rs",
           "1648 Qt comparisons, scoped confirmation and volatile drafts, link warnings pending")
