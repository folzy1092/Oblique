"""Map the sparse custom JSON, including fields missing from Defaults()."""

import collections
import json
import re

from source import CONFIG, PRESETS, SECTIONS, SRC, lineno, ref, require


def words(text):
    return set(text.split())


# These keys are accessed through Qt's typed lookup without explicit Defaults().
# Undefined.toBool() and Undefined.toInt() yield false and 0 respectively.
EXTRA = {
    "cat_notify": False, "exd_shot_theme": 0, "exd_shot_hide_date": False,
    "exd_shot_hide_reactions": False, "exd_shot_hide_badges": False,
    "exd_shot_spoilers": False, "ayu_ghost_mode": False,
}
MARKERS = words("""
    migrated_local_premium maw_migrated_ws_proxy_06 maw_migrated_ai_opencode_068
    maw_migrated_rail_ai_068 migrated_ayu_keep_deleted maw_migrated_ghost_07
""")
GHOST_MODES = words("read stories online typing offline")
ALIASES = {f"ayu_ghost_{key}": f"ghost_{key}" for key in GHOST_MODES}
ALIASES.update({
    "ayu_ghost": "ghost_* (legacy master)",
    "ayu_features": "ayu_keep_deleted + ghost_* (legacy gate)",
    "ayu_save_deleted": "ayu_keep_deleted (conditional)",
})
REDIRECTS = {
    "translate_button": ("Core.translateButtonEnabled", 1766),
    "translate_chats": ("Core.translateChatEnabled", 1772),
    "translate_target": ("Core.translateToRaw", 1809),
    "translate_skip": ("Core.skipTranslationLanguages", 1840),
    "hide_archive": ("Session.archiveInMainMenu", 1990),
}
EXCLUDED = words("""
    ghost_read ghost_stories ghost_online ghost_typing ghost_offline
    deleted_mark translucent_deleted keep_locally_peers maw_keep_unread_peers
    sbx_leak_tokens local_premium local_premium_emoji premium_no_ads
    poll_results_before_voting exd_save_ttl menu_history exd_sync_keys
    plugins_no_auto_safe plugins_unknown_sources
""")
SECRETS = words("""
    guard_llm_key port_llm_key ws_proxy_secret mtproxy_list ai_chat_key ai_chat_llm_key
""")
PERSONAL = words("""
    streamer_shown streamer_hidden streamer_presets feed_hidden feed_categories
    feed_category favorite_emoji plugins_pinned exd_radar_words
    maw_video_bg_path maw_wallpapers_library maw_wallpapers_active_id maw_chat_wallpapers
    maw_quick_bar_peers notify_sound ringtone_sound app_icon
""")
INTERNAL = words("""
    install_conf guard_model_check guard_model_version plugins_guard_blocked
    md3_intro_shown exd_sync_date exd_presets_changed exd_update_skip mtproxy_updated
    wizard_shown changelog_seen premium_wizard_shown maw_installed_tag maw_onboarding_done
""")
ORPHANS = words("""
    material_design maw_motion_blur streamer_private streamer_channels
    margy_markup_size margy_markup_dim margy_markup_rainbow margy_markup_button
    margy_markup_emoji margy_markup_outline
""")
STATIC = {
    "maw_quick_bar_enabled": ("maw_quick_chats_bar", 132, 894),
    "maw_quick_bar_show_names": ("maw_quick_chats_bar", 136, 905),
    "maw_quick_bar_peers": ("maw_quick_chats_bar", 141, 166),
    "maw_rail_items": ("maw_side_rail", 110, 56),
    "maw_rail_bottom_items": ("maw_side_rail", 123, 50),
    "maw_rail_nav_pos": ("maw_side_rail", 136, 347),
    "maw_rail_show_menu": ("maw_side_rail", 140, 353),
    "maw_rail_show_theme": ("maw_side_rail", 144, 354),
    "maw_rail_show_edit": ("maw_side_rail", 148, 355),
    "maw_rail_compact": ("maw_side_rail", 152, 356),
    "maw_wallpapers_library": ("maw_video_bg", 2361, 2414),
    "maw_wallpapers_active_id": ("maw_video_bg", 2380, 2415),
    "maw_chat_wallpapers": ("maw_video_bg", 2384, 2416),
}
EXTRA_ROUTES = {
    "keep_locally_peers": 920, "maw_keep_unread_peers": 924, "ayu_ghost_read_after": 974,
    "ghost_read": 878, "ghost_stories": 882, "ghost_online": 962,
    "ghost_typing": 966, "ghost_offline": 970, "ayu_keep_deleted": 978,
}
# Contracts reflect observed controls or clamps in consumers. The legacy preset
# allowlist is a separate column and often has different bounds.
OPTIONS = {
    "translate_provider": "0 Telegram|1 Google",
    "smooth_scroll_speed": "0 slow|1 normal|2 fast|3 faster",
    "download_boost": "0 off|1 fast|2 ultra",
    "hide_phone_mode": "0 blur|1 unknown",
    "plugins_guard": "0 auto|1 manual|2 off",
    "guard_llm_provider": "0 none|1 Groq|2 OpenRouter|3 DeepSeek|4 OpenAI|5 Mistral",
    "port_llm_provider": "0 none|1 OpenAI|2 Anthropic|3 OpenRouter|4 Groq|5 DeepSeek|6 Ollama|7 LM Studio|8 custom|9 Gemini",
    "port_llm_mode": "0 agent|1 single",
    "guard_model_check": "integer timestamp",
    "deleted_mark": "0..4",
    "show_id_dc": "0 hidden|1 Telegram|2 bot",
    "avatar_corners": "0..28",
    "folder_title_style": "0 both|1 text|2 icons",
    "folder_counter": "0 all|1 unmuted",
    "streamer_capture": "0 visible|1 black|2 hidden",
    "streamer_phone": "0 unknown|1 spoiler|2 show",
    "streamer_username": "0 spoiler|1 hidden|2 show",
    "streamer_id": "0..2",
    "feed_category": "index into feed_categories",
    "sticker_size": "4..20",
    "sticker_time": "0 default|1 side|2 hidden",
    "auto_update": "0 install|1 download|2 off",
    "video_seek_step": "UI 5|10|15|30 seconds",
    "exd_sync_date": "integer timestamp",
    "exd_presets_changed": "integer timestamp",
    "ws_proxy_port": "0 auto or user port",
    "ws_proxy_buf_kb": "4..65536",
    "ws_proxy_pool": "0..64",
    "mtproxy_updated": "integer timestamp",
    "changelog_seen": "version integer",
    "cats_skin": "0..3",
    "cats_count": "1..12",
    "cats_size": "40..160",
    "cats_speed": "20..300",
    "cats_jump_height": "30..200",
    "cats_jump_chance": "0..200",
    "cats_wave_amp": "0..200",
    "cats_opacity": "20..100",
    "cats_direction": "0..2",
    "cats_scope": "0 all|1 people|2 chats/channels",
    "transcribe_provider": "0 Telegram|1 Gemini",
    "bottom_button": "0 mute|1 discuss|2 hidden",
    "exd_round_size": "0 small|1 medium|2 large",
    "ai_chat_model": "0..2 unless custom",
    "ai_chat_role": "0 assistant|1 translator|2 editor|3 summary",
    "ai_chat_history": "0 none|1 last 10|2 last 30|3 all",
    "ai_chat_temperature": "0..20 divided by 10",
    "plugins_window_sort": "0 pinned|1 name|2 enabled|3 date",
    "ai_chat_llm_provider": "0 builtin|1..9 as port_llm_provider|10 Kimi|11 free|12 CLI",
    "plugins_guard_level": "0 maximum|1 standard|2 optimal",
    "maw_glass_blur": "0..48", "maw_glass_opacity": "15..85",
    "maw_glass_bubble_opacity": "20..95", "maw_true_clear_opacity": "30..100",
    "maw_glass_radius": "8..28",
    "maw_anim_intensity": "0 reduced|1 smooth|2 expressive",
    "maw_anim_speed": "50..180", "maw_avatar_shape": "0..8",
    "maw_live_wallpaper": "0 or catalog index 1..21",
    "maw_studio_bg_style": "-1 random|0 off|1..6 studio",
    "maw_studio_bg_fps": "10..120 (UI 15/24/30/45/60)",
    "maw_studio_bg_res": "480..1920 (UI 640/720/1024/1280/1600)",
    "maw_anim_fps": "30..240", "maw_bass_volume": "0..100",
    "maw_typing_style": "0 pulse|1 bounce|2 glow|3 sparks|4 ripple|5 typewriter",
    "maw_typing_color_mode": "0 accent|1 rainbow|2 cyan|3 rose|4 mono",
    "maw_typing_speed": "50..200", "maw_typing_intensity": "30..150",
    "maw_typing_size": "60..160",
    "maw_video_bg_dim": "0..85", "maw_video_bg_blur": "0..24",
    "maw_video_bg_speed": "25..200", "maw_video_bg_fps": "15..120",
    "maw_video_bg_fit": "0..2", "maw_video_bg_zoom": "100..160",
    "maw_video_bg_tint": "0..60", "maw_video_bg_saturation": "0..150",
    "maw_rail_nav_pos": "0 top|1 bottom|2 hidden",
    "maw_ram_limit_mb": "200..2048 (default 512)",
    "exd_shot_theme": "0 current|1..4 available embedded palettes",
    "maw_accent_color": "QColor name, fallback #A6979C",
    "maw_rail_items": "CSV chats/contacts/calls/saved/settings/search/archive/plugins/ghost/ai/night",
    "maw_rail_bottom_items": "CSV of rail entries",
    "maw_quick_bar_peers": "CSV nonzero peer IDs, preserve first occurrence",
    "maw_chat_wallpapers": "peer to wallpaper id",
    "maw_wallpapers_library": "wallpaper descriptors",
    "maw_wallpapers_active_id": "wallpaper id",
    "maw_video_bg_path": "local path",
    "menu_quick_items": "ordered action CSV", "menu_order": "ordered action CSV",
    "menu_hidden": "action CSV", "streamer_presets": "JSON object as string",
}
for _direction in ("incoming", "outgoing"):
    for _click in ("double", "right"):
        OPTIONS[f"{_click}_click_{_direction}"] = "0 reply|1 reaction|2 edit|3 copy|4 forward|5 none"


def parse_default(raw):
    names = {"QString()": '""', "QJsonArray()": "[]", "QJsonObject()": "{}"}
    raw = names.get(raw, raw)
    if raw.startswith('u"') and raw.endswith('"_q'):
        raw = raw[1:-2]
    value = json.loads(raw)
    require(not isinstance(value, str) or not value or value in {
        "ayu=0", "reply,delete,copy,forward,pin", "opencode/big-pickle", "#A6979C",
        "chats,contacts,calls,saved,plugins,settings",
    }, "An unreviewed string appeared in Defaults")
    return value


def defaults(text):
    return {
        m[1]: (parse_default(m[2]), lineno(text, m.start()))
        for m in re.finditer(r'\{\s*u"(\w+)"_q,\s*(.*?)\s*\},', text.split("Config &Config::Instance()")[0])
    }


def preset_options(source):
    results = {}
    for match in re.finditer(
        r'\{\s*u"(\w+)"_q,\s*\{ ValueKind::(\w+)(?:, (\d+), (\d+))? \}', source.code[PRESETS]
    ):
        k, kind, a, b = match.groups()
        results[k] = f"{a}..{b}" if kind == "Int" else kind
    require(len(results) == 154, "Review preset schema change")
    return results


def rules(path):
    result = {}
    text = path.read_text(encoding="utf-8")
    for match in re.finditer(r'\(\s*"(\w+)",\s*(Bool|Integer|Color|Rail)\(([^)]*)\)', text):
        k, kind, raw = match.groups()
        vals = json.loads("[" + raw + "]")
        require(k not in result, "Duplicate key in reviewed Rust table")
        options = f"{vals[1]}..{vals[2]}" if kind == "Integer" else {
            "Bool": "false|true", "Color": "#RRGGBB", "Rail": "reviewed CSV",
        }[kind]
        result[k] = (kind, options, vals[0])
    require(result and sorted(result) == list(result), "Rust rule table absent or unsorted")
    return result


NOT_STARTED = "НЕ НАЧАТО"
IN_PROGRESS = "В РАБОТЕ"
BLOCKED = "ЗАБЛОКИРОВАНО"
EXCEPTION = "ИСКЛЮЧЕНО С ОБОСНОВАНИЕМ"

MIG_COLUMNS = [
    "id", "legacy_key", "source", "scope", "old_type", "old_default", "old_domain",
    "preset_domain", "alias_or_override", "source_definition", "source_entry",
    "source_consumer", "visibility", "new_key", "new_type", "new_domain", "transform",
    "treatment", "reason", "requirement", "test", "status",
]
PARITY_COLUMNS = [
    "id", "requirement", "surface", "function_or_option", "values", "source_entry",
    "source_consumer", "source_visibility", "acceptance", "treatment", "status",
    "source_evidence", "stand", "ci", "native", "public",
]


def ref_index(source, names):
    index = collections.defaultdict(list)
    patterns = re.compile(r'"(\w+)"')
    for path, cpp in source.code.items():
        if path in (PRESETS, CONFIG, "extera/extera_lang.cpp"):
            continue
        if "Extera" not in cpp and "extera" not in cpp and "Maw" not in cpp:
            continue
        for number, line in enumerate(cpp.splitlines(), 1):
            for key in patterns.findall(line.partition("//")[0]):
                if key in names:
                    index[key].append((path, number, line.strip()))
    return index


def value_type(value):
    return {bool: "bool", str: "string", int: "int", list: "array", dict: "object"}[type(value)]


def surface(key):
    groups = [
        ("UI-04", "Navigation", "maw_quick_bar_ maw_rail_ menu_order menu_hidden folder_ hide_archive hide_all_chats"),
        ("UI-02", "Glass/MD3", "maw_glass maw_base_md3 maw_true_clear_ maw_accent md3 material_design"),
        ("UI-03", "Desktop", "maw_frameless app_icon notify_sound ringtone_sound"),
        ("UI-11", "Wallpapers", "maw_wallpaper maw_live_wallpaper maw_studio_bg_ maw_video_bg_ maw_chat_wallpapers"),
        ("UI-10", "Motion", "maw_anim_ maw_motion_blur maw_avatar_ smooth_scroll"),
        ("UI-12", "Player", "maw_music_island profile_music_cover exd_profile_music_card"),
        ("UI-13", "Personalization", "maw_lite_ maw_opt_ maw_ram_ maw_onboarding_ wizard_shown"),
        ("UI-07", "Composer", "maw_bass_ maw_typing_ cats_ cat_notify chars_counter comma_ hide_send_as inline_math"),
        ("F-03", "Actions and feed", "menu_ exd_shot_ feed_ exd_keyword_ exd_radar_ exd_noise_ exd_paste_ exd_link_"),
        ("F-04", "Media/translation", "translate_ video_ exd_round_ pause_on_ always_send_hd prefer_original_quality sticker_"),
        ("F-05", "Streamer mode", "streamer_ capture_protection hide_phone"),
        ("F-07", "Plugins", "plugins_ guard_ port_ sbx_"),
        ("F-08", "Network and presets", "ws_proxy mtproxy_ exd_sync_ exd_presets_ download_boost upload_boost"),
        ("F-09", "Updates", "auto_update exd_update_ changelog_seen maw_installed_tag"),
        ("F-10", "Supporter arrows", "external_supporter_badges"),
        ("F-11", "External integration", "margy_ ai_chat_ transcribe_provider"),
        ("SEC-01", "Legacy restricted features", "ghost_ ayu_ premium_ local_premium exd_save_ttl keep_locally_ maw_keep_unread_ deleted_mark translucent_deleted poll_results_before_voting"),
        ("MIG-06", "Internal markers", "install_conf migrated_ maw_migrated_"),
    ]
    for owner, name, prefixes in groups:
        if key.startswith(tuple(prefixes.split())):
            return owner, name
    return "UI-14", "Chats and appearance"


def find_entry(key, refs):
    priority = [
        (SECTIONS, 1230), ("settings/sections/settings_notifications.cpp", 1),
        ("extera/maw_onboarding.cpp", 700), ("extera/maw_margygram.cpp", 1930),
        ("extera/extera_streamer.cpp", 1390), ("extera/exd_cats_on_composer.cpp", 1450),
        ("extera/exd_message_shot.cpp", 440), ("extera/maw_glass.cpp", 1450),
        ("extera/maw_typing_anim.cpp", 760), ("extera/maw_optimization.cpp", 900),
        ("extera/maw_studio_bg.cpp", 1960), ("extera/maw_litegram.cpp", 58),
        ("extera/exd_md3.cpp", 320), ("extera/maw_video_bg.cpp", 3935),
        ("extera/extera_plugins_ui.cpp", 6085), ("extera/exd_update_box.cpp", 1),
    ]
    for path, start in priority:
        if key in INTERNAL:
            return "-"
        for p, n, _ in refs:
            if p == path and n >= start:
                return ref(p, n)
    for p, n, line in refs:
        if re.search(r"(?:setBool|setString|setInt|setFlag|addToggle|addSlider)\(", line):
            return ref(p, n)
    return "-"


def routes(key, refs, source):
    if key in MARKERS:
        return "-", source.locate(CONFIG, rf'_values.contains\(u"{key}"'), "internal migration marker"
    if key == "external_supporter_badges":
        text = source.arrows[SRC + SECTIONS].splitlines()
        num = next(i for i, line in enumerate(text, 1) if key in line)
        return f"branch/{SECTIONS}:{num}", "branch/extera/maw_external_supporters.h", "branch only, off by default"
    if key in REDIRECTS:
        field, num = REDIRECTS[key]
        return ref(SECTIONS, num), field, "different source of truth"
    if key in ORPHANS:
        return "-", "-", "no direct consumer of this key"
    if key == "maw_radial_menu":
        return "-", "extera/maw_radial_menu.cpp:1141", "disabled, no external invocation"
    if key == "wide_posts_group":
        return ref(SECTIONS, 3118), "-", "group ID only, child switches persist"
    if key == "ayu_ghost_mode":
        return "extera/maw_side_rail.cpp:182", "-", "orphan toggle, unrelated to active ghost keys"
    if key in ALIASES and key != "ayu_features":
        return "-", source.locate(CONFIG, rf'\b(?:old|contains)\(u"{key}"'), "legacy alias"
    if key in STATIC:
        path, reader, writer = STATIC[key]
        path = f"extera/{path}.cpp"
        return ref(path, writer), ref(path, reader), "named key constant"
    if re.fullmatch("streamer_(bots|groups|private|channels)_(avatar|name|text)", key):
        return "extera/extera_streamer.cpp:927", "extera/extera_streamer.cpp:94", "constructed key"
    entry = find_entry(key, refs)
    if key in EXTRA_ROUTES:
        return entry, ref(CONFIG, EXTRA_ROUTES[key]), "configuration accessor"
    if key == "maw_live_wallpaper":
        return "extera/extera_ai_chat.cpp:402", "-", "write only, catalog uses video paths"
    if key == "translate_follow_app":
        return ref(SECTIONS, 1807), ref(SECTIONS, 1788), "label and Core translation selection"
    if key == "install_conf":
        return "-", ref(CONFIG, 536), "installer marker"

    def score(r):
        path, _, line = r
        direct = re.search(r"(?:Bool|Int|String|[a-z]+Value|valueOf)\(", line)
        writer = re.search(r"(?:setBool|setInt|setString|setValue)\(", line)
        return (
            path.startswith("settings/") or path in ("extera/exd_settings_sync.cpp", "extera/maw_onboarding.cpp"),
            bool(writer), not bool(direct),
            path == "core/application.cpp", path, r[1],
        )

    candidates = [
        r for r in refs
        if r[0] not in (SECTIONS, "extera/exd_settings_sync.cpp")
        or (r[0] == "extera/exd_settings_sync.cpp" and r[1] > 60)
    ]
    if not candidates:
        return entry, "-", "control only, no external consumer located"
    path, number, _ = min(candidates, key=score)
    visibility = "internal" if key in INTERNAL else "control or writer + reference" if entry != "-" else "reference only"
    return entry, ref(path, number), visibility


def policy(key, mapped, visibility):
    if key.startswith("ayu_") or key in EXCLUDED:
        why = "SEC-01 · bypass, retention or entitlement restrictions"
        if key.startswith(("plugins_", "sbx_")):
            why = "SEC-06 · trust and protection cannot transfer"
        if key == "exd_sync_keys":
            why = "SEC-02 · no secret synchronization"
        return "exclude", why, EXCEPTION
    if key == "maw_radial_menu":
        return "exclude", "UI-13 · disabled source feature", EXCEPTION
    if key in SECRETS:
        return "skip", "SEC-02 · sensitive material stays in the source", EXCEPTION
    if key in MARKERS or key in INTERNAL:
        return "skip", "MIG-06 · installer, migration or runtime state", EXCEPTION
    if mapped:
        reason = "MIG-06 · typed data only, no action or UI activation"
        if key in {
            "maw_glass", "md3", "maw_base_md3", "maw_accent_color", "maw_rail_compact",
            "maw_quick_bar_enabled", "maw_quick_bar_show_names", "maw_hide_chatlist_avatars",
            "maw_avatar_shape", "maw_avatar_rotate", "maw_glass_radius", "maw_glass_bubble_opacity",
            "maw_glass_opacity", "maw_opt_static_md3e", "maw_anim_hover", "md3_rounded_selection",
            "maw_opt_pause_bg", "maw_opt_lite_glass", "md3_expressive",
            "maw_studio_bg_style", "maw_studio_bg_fps", "maw_studio_bg_res", "time_with_seconds",
            "chars_counter", "edited_icon", "remove_message_tail",
            "avatar_corners", "name_accent", "disable_number_rounding", "folder_counter", "hide_all_chats",
            "maw_anim_enabled", "maw_anim_intensity",
            "maw_anim_speed", "maw_anim_fps", "maw_glass_border", "maw_glass_unified_bg",
        }:
            reason = "MIG-06 · affects local appearance, device parity pending"
        elif key in {"maw_rail_items", "maw_rail_bottom_items", "maw_rail_nav_pos", "maw_rail_show_theme"}:
            reason = "MIG-06 · compatible shortcuts only, core actions remain accessible"
        elif key in {"double_click_incoming", "double_click_outgoing"}:
            reason = "UI-06 · direct text forwarding requires confirmation, unsupported reactions remain inert"
        elif key in {"exd_shot_background", "exd_shot_hide_date", "exd_shot_theme"}:
            reason = "F-03 · affects message snapshots, current colors or one light and one dark palette"
        elif key in {"streamer_mode", "streamer_full", "streamer_everywhere", "streamer_capture"} or re.fullmatch(
                "streamer_(bots|groups|private|channels)_(avatar|name|text)", key):
            reason = "F-05 · hides names, avatars and texts on screen, device parity pending"
        elif key == "exd_paste_guard":
            reason = "MIG-06 · imported choice controls local warnings and confirmation"
        if key in ORPHANS or key in REDIRECTS or key in ("wide_posts_group", "maw_live_wallpaper"):
            reason = "MIG-06 · inert only, " + visibility
        return "map", reason, IN_PROGRESS
    if key in PERSONAL:
        return "skip", "MIG-09 · requires explicit local selection or account mapping", BLOCKED
    if key.startswith(("ai_chat", "guard_llm", "port_llm", "margy_", "exd_sync_")):
        return "skip", "SEC-07 · no transfer to external services", BLOCKED
    if key.startswith(("ws_proxy", "mtproxy_")):
        return "skip", "F-08 · proxy requires review and fresh consent", BLOCKED
    if key.startswith("plugins_"):
        return "skip", "MIG-08 · require fresh plugin permission", BLOCKED
    if key.startswith("streamer_hotkey"):
        return "skip", "SEC-05 · new OS permission required", BLOCKED
    if key == "external_supporter_badges":
        return "skip", "F-10 · optional branch, explicit opt-in required", BLOCKED
    return "skip", "MIG-06 · no reviewed transform, original retained", NOT_STARTED


def custom_rows(source, rust_rules):
    values = defaults(source.code[CONFIG])
    actual = defaults(source.arrows[SRC + CONFIG])
    missing = set(actual) - set(values)
    require(missing == {"external_supporter_badges"} and len(values) == 351, "Defaults changed")
    require(all(actual[k][0] == v[0] for k, v in values.items()), "Branch changes default")
    presets = preset_options(source)
    require(set(presets) <= set(values), "Unidentified preset key")
    for key in sorted(MARKERS):
        marker = source.locate(CONFIG, rf'_values.contains\(u"{key}"')
        values[key] = (False, int(marker.split(":")[-1]))
    for key, value in EXTRA.items():
        values[key] = (value, None)
    values["external_supporter_badges"] = actual["external_supporter_badges"]
    require(set(rust_rules) <= set(values), "Unidentified Rust migration key")
    names = set(values)
    refs = ref_index(source, names)
    for key, (old, number) in values.items():
        kind = value_type(old)
        domain = OPTIONS.get(key, "false|true" if kind == "bool" else "text")
        require(kind != "int" or key in OPTIONS, "Missing integer domain")
        legacy = "Defaults"
        defn = ref(CONFIG, number) if number else ref(*refs[key][0][:2])
        if key in EXTRA:
            legacy = "implicit Qt fallback"
        elif key in MARKERS:
            legacy = "presence marker"
        elif key in missing:
            legacy, defn = "feature branch", "branch/" + defn
        entry, reader, visibility = routes(key, refs[key], source)
        newkey, newtype, newdomain, transform = "-", "-", "-", "none"
        if key in rust_rules:
            newtype, newdomain, dflt = rust_rules[key]
            require(type(dflt) is type(old) and dflt == old, f"Rust default drift for {key}")
            newkey, transform = key, "v1 validate"
        treatment, reason, status = policy(key, key in rust_rules, visibility)
        require((treatment == "map") == (key in rust_rules), "Unsafe Rust rule")
        alias = ALIASES.get(key, REDIRECTS.get(key, ["-"])[0])
        default = "absent" if key in MARKERS else json.dumps(old, ensure_ascii=False)
        feature, view = surface(key)
        mid = "CFG." + key
        test = "typed_schema" if key in rust_rules else "source-policy"
        migration = [
            mid, key, "extera.json/" + legacy, "profile", kind, default, domain,
            presets.get(key, "-"), alias, defn, entry, reader, visibility, newkey,
            newtype, newdomain, transform, treatment, reason, "MIG-06", test, status,
        ]
        parity = [
            mid, feature, view, key, domain, entry, reader, visibility,
            "restore choice, verify effect and reopen", "port pending", NOT_STARTED,
            defn, "-", "-", "-", "-",
        ]
        if status == EXCEPTION:
            parity[8:11] = ["no activation or effect", reason, EXCEPTION]
        elif key == "exd_paste_guard":
            reason = "MIG-06 · imported choice controls local warnings and confirmation"
        elif key in ORPHANS or key in REDIRECTS or key in ("wide_posts_group", "maw_live_wallpaper"):
            parity[8:11] = ["confirm true backing field", visibility, BLOCKED]
        elif status == BLOCKED:
            parity[8:11] = ["reject automatic activation", reason, BLOCKED]
        yield migration, parity
