"""Expand native Qt settings, historic block identifiers and experimental controls."""

from collections import defaultdict
import re

from settings import BLOCKED, EXCEPTION, NOT_STARTED
from source import lineno, ref, require

NATIVE = {
    "Core": ("core/core_settings", "Settings", "profile"),
    "Session": ("main/main_session_settings", "SessionSettings", "account"),
    "Proxy": ("core/core_settings_proxy", "SettingsProxy", "profile"),
}
INITIALIZERS = {
    "sendSubmitWay": "Enter", "floatPlayerColumn": "Second", "floatPlayerCorner": "TopRight",
    "dialogsWithChatWidthRatio": "DefaultDialogsWidthRatio()",
    "dialogsNoChatWidthRatio": "DefaultDialogsWidthRatio()", "videoQuality": "height=480",
    "selectorTab": "Emoji", "supportSwitch": "Next", "setupEmailState": "None",
    "tryIPv6": "!Windows", "hardwareAcceleratedVideo": "macOS true, other false",
}
ENUMS = {
    "ScreenCorner": "0 TopLeft|1 TopRight|2 BottomRight|3 BottomLeft",
    "NotifyView": "0 preview|1 name|2 nothing",
    "WorkMode": "0 both|1 tray|2 window",
    "CloseBehavior": "0 quit|1 taskbar|2 background",
    "MTP::ProxyData::Settings": "0 system|1 enabled|2 disabled",
}
# These are symbolic key identifiers in Qt's generic preference maps. They
# are not the contents of any profile. Paths point to the declaration/use.
PREFS = [
    ("profile", "screen-reader-mode-disabled", "bool", "false", "core/core_settings.h"),
    ("profile", "automation.enabled", "bool", "false", "core/external_control.cpp"),
    ("profile", "windows_state", "QByteArray", "empty", "window/window_saved_windows.cpp"),
    ("profile", "windows_state.restore", "bool", "false", "window/window_saved_windows.cpp"),
    ("profile", "windows_state.asked", "bool", "false", "window/window_saved_windows.cpp"),
    ("profile", "ai_compose_style_tooltip_hidden", "bool", "false", "boxes/compose_ai_box.cpp"),
    ("profile", "ai_compose_tooltip_hidden", "bool", "false", "history/history_widget.cpp"),
    ("profile", "send_as_file_tooltip_hidden", "bool", "false", "history/history_widget.cpp"),
    ("profile", "rich_paste_toast_hidden", "bool", "false", "chat_helpers/rich_paste_toast.cpp"),
    ("profile", "dictionaries_id_scheme", "int", "0", "chat_helpers/spellchecker_locale_ids.h"),
    ("account", "wallet_card_drag_hint_hidden", "bool", "false", "wallet/wallet_own_card.cpp"),
    ("account", "wallet_fiat_currency", "QString", "locale fallback", "wallet/wallet_rates.cpp"),
    ("account", "wallet_intro_tooltip_shown", "bool", "false", "wallet/wallet_content.cpp"),
    ("account", "gift_auction_about_shown", "bool", "false", "boxes/star_gift_auction_box.cpp"),
    ("account", "gift_move_keep_on_profile", "bool", "true", "boxes/transfer_gift_box.cpp"),
]


def pair(group, key, source, scope, oldtype, default, domain, definition, entry, consumer,
         visibility, restriction="", alias="-", include_parity=True):
    sensitive = re.search(r"wallet|token|dbiKey$|mtpAuthorization|trustedPeers|automation\.enabled", key, re.I)
    why = restriction or (
        "SEC-04/10 · protected state or permission, no implicit transfer" if sensitive else
        "MIG-04 · no reviewed Qt profile reader"
    )
    uid = group + "." + key
    migration = [
        uid, key, source, scope, oldtype, default, domain, "-", alias,
        definition, entry, consumer, visibility, "-", "-", "-", "none", "skip",
        why, "MIG-04", "source-policy", EXCEPTION if sensitive else BLOCKED,
    ]
    parity = [
        uid, "UI-14", group, key, domain, entry, consumer, visibility,
        "change, persist and reopen within scope", "source review only", NOT_STARTED,
        definition, "-", "-", "-", "-",
    ] if include_parity else None
    return migration, parity


def native_rows(source):
    declared = defaultdict(list)
    # Core::* and Main::SessionSettings have overloaded or conditional defaults.
    # Keep per-window members distinct from profile-wide defaults.
    field = re.compile(
        r"^\t([\w:<>, ]+) _(\w+)(?:\s*=\s*([^;]+))?;([^\n]*)$", re.M,
    )
    for group, (path, cls, scope) in NATIVE.items():
        hpp = source.code[path + ".h"]
        cpp = source.code[path + ".cpp"]
        private = hpp.rindex("private:")
        serialization_start = cpp.index(cls + "::serialize()")
        serialization_stop = cpp.index(cls + ("::setFromSerialized(" if group == "Proxy" else "::addFromSerialized("))
        for match in field.finditer(hpp, private):
            type_, key, default, comment = match.groups()
            if "event_stream" in type_:
                continue
            if (group, key) in declared:
                require(key == "hardwareAcceleratedVideo", "Review duplicate settings field")
                continue
            declared[group, key].append(match.start())
            default = INITIALIZERS.get(key, (default or "type default").strip())
            default = {
                "kDefaultVolume": "0.9",
                "kDefaultProxyRotationTimeout": "10",
                "kDefaultSupportChatsLimitSlice": "604800 s",
            }.get(default, default)
            domain = ENUMS.get(type_, "false|true" if type_ in ("bool", "rpl::variable<bool>") else type_)
            if key == "proxyRotationTimeout":
                domain = "5|10|15|30|60"
            dref = ref(path + ".h", lineno(hpp, match.start()))
            serpos = re.compile(rf"\b_{key}\b").search(cpp, serialization_start, serialization_stop)
            is_window = "per-window" in comment or "p-w" in comment
            reader = re.compile(rf"\b_{key}\b").search(cpp, serialization_stop)
            get = re.compile(rf"\b_{key}\b").search(hpp, 0, private)
            entry = ref(path + ".h", lineno(hpp, get.start())) if get else "-"
            visibility = "serializer reference" if serpos else "field, persistence unconfirmed"
            consumer = ref(path + ".cpp", lineno(cpp, (serpos or reader).start())) if serpos or reader else "-"
            yield pair(
                group, key, path + ".h", scope + ("/window" if is_window else ""),
                type_, default, domain, dref, entry, consumer, visibility,
            )
    for scope, key, type_, default, source_path in PREFS:
        definition = source.locate(source_path, '"' + re.escape(key) + '"')
        yield pair(
            "Pref", key, "generic preference map", scope, type_, default,
            "false|true" if type_ == "bool" else type_, definition, definition, definition,
            "named preference",
        )


def block_rows(source):
    for group, path, reader in (
        ("dbi", "storage/details/storage_settings_scheme.h", "storage/details/storage_settings_scheme.cpp"),
        ("lsk", "storage/storage_account.cpp", "storage/storage_account.cpp"),
    ):
        enum = re.compile(rf"^\s*({group}\w+) = (0x[0-9a-f]+|\d+),", re.M)
        for m in enum.finditer(source.code[path]):
            name, value = m.groups()
            definition = ref(path, lineno(source.code[path], m.start(1)))
            case = re.search(rf"\bcase {name}:", source.code[reader])
            if case:
                target = ref(reader, lineno(source.code[reader], case.start()))
            elif name in ("dbiVersion", "dbiEncryptedWithSalt", "dbiEncrypted"):
                target = source.locate("storage/localstorage.cpp", rf"blockId == {name}\b")
            else:
                target = "-"
            visibility = "reader dispatch" if target != "-" else "identifier without located dispatch"
            if "Old" in name or "Legacy" in name:
                visibility = "legacy, " + visibility
            yield pair(
                "Block", name, path, "account" if group == "lsk" else "settings block",
                "Qt block", "-", value, definition, "-", target, visibility,
                include_parity=False,
            )


def experimental_rows(source):
    const = {}
    opts = re.compile(r"base::options::(toggle|option<\w+>)\s+(\w+)\(\{(.*?)\n\}\);", re.S)
    for path, text in source.code.items():
        for m in re.finditer(r'\b(k\w+)\[\]\s*=\s*"([\w.-]+)"', text):
            const[m[1]] = m[2]
    for path, text in source.code.items():
        for m in opts.finditer(text):
            type_, symbol, body = m.groups()
            raw = re.search(r"\.id = ([^,\n]+)", body)[1].split("::")[-1]
            key = raw.strip('"') if raw.startswith('"') else const[raw]
            type_ = "bool" if type_ == "toggle" else type_[7:-1]
            def_match = re.search(r"\.defaultValue = ([^,\n]+)", body)
            default = def_match[1] if def_match else {"bool": "false", "int": "0", "QString": "empty"}[type_]
            definition = ref(path, lineno(text, m.start()))
            entry = re.search(rf"\b{raw}\b", source.code["settings/settings_experimental.cpp"])
            settings = "settings/settings_experimental.cpp"
            entry = ref(settings, lineno(source.code[settings], entry.start())) if entry else "-"
            use = re.search(rf"\b{symbol}\b", text[m.end():])
            reader = ref(path, lineno(text, m.end() + use.start())) if use else "-"
            yield pair(
                "Experimental", key, "experimental_options.json", "profile",
                type_, default, "false|true" if type_ == "bool" else type_, definition, entry, reader,
                "experimental, scoped" if ".scope =" in body else "experimental",
                "MIG-06 · no implicit opt-in to experimental options",
            )
