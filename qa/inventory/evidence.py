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
           "plain text bubble corners and tails, adjacent direct-chat rows, device parity pending")
    record("CFG.double_click_incoming CFG.double_click_outgoing", "crates/desktop/src/chats/double_click.rs",
           "plain text gestures only, reactions and forwarding unavailable")
    record("CFG.maw_glass_unified_bg", "crates/desktop/src/chats.rs",
           "mode and unified-background gating of Studio wallpaper, paired GPU measurements pending")
    record("MOD.exd_md3 MOD.maw_glass PAGE.Appearance", "crates/desktop/src/theme.rs",
           "4 modes, synthetic light and dark frames")
    record("UI.split-third UI.split-quick MOD.maw_quick_chats_bar MOD.maw_side_rail",
           "crates/desktop/src/chats.rs", "split and single synthetic conversations")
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
           "RPC.api.messages.deleteMessages RPC.api.messages.toggleDialogPin RPC.api.folders.editPeerFolders",
           "crates/telegram/src/actions.rs", "synthetic action checks, no live acceptance")
    record("CFG.md3", "crates/desktop/src/wizard.rs", "local style resolution")
    record("CFG.maw_rail_items CFG.maw_rail_bottom_items CFG.maw_rail_nav_pos CFG.maw_rail_show_theme",
           "crates/desktop/src/navigation.rs", "ordered compatible shortcuts, app defaults and native undo")
    record("RPC.api.upload.getFile", "crates/telegram/src/documents.rs",
           "bounded explicit UTF-8 document download, no CDN or resume")
    record("RPC.api.users.getFullUser", "crates/telegram/src/documents.rs",
           "privacy recheck for text downloads only, synthetic replies")
    record("RPC.api.updates.getDifference RPC.api.updates.getChannelDifference",
           "crates/telegram/src/account.rs", "gap recovery requests, live synchronization unverified")
    record("RPC.api.auth.logOut", "crates/telegram/src/account.rs", "explicit logout, live verification pending")
    record("RPC.api.account.getPassword RPC.api.auth.checkPassword", "crates/telegram/src/wire.rs",
           "delegated sign-in flow, no live account verification")
    record("MOD.maw_presets_store", "crates/migration/src/lib.rs", "local explicit-only import and reviewed undo")
    record("CFG.exd_paste_guard MOD.exd_safety", "crates/desktop/src/paste_guard.rs",
           "1648 Qt comparisons, scoped confirmation and volatile drafts, link warnings pending")
