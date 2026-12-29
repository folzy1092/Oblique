"""User-facing routes, data classes and generated source catalogs."""

import ast
import collections
import csv
from pathlib import Path
import re

from source import SRC, SECTIONS, lineno, ref, require
from settings import BLOCKED, EXCEPTION, IN_PROGRESS, NOT_STARTED

HERE = Path(__file__).resolve().parent


def local_table(name):
    with (HERE / name).open(encoding="utf-8") as source:
        yield from csv.DictReader(source, delimiter="\t")


def check_reference(source, value):
    path, i = value.rsplit(":", 1)
    require(path in source.texts and 0 < int(i) <= len(source.texts[path].splitlines()),
            "Invalid source reference " + value)
    return source.texts[path].splitlines()[int(i) - 1].strip()


def data_rows(source):
    for row in local_table("data_classes.tsv"):
        uid, requirement, label, fmt, scope, entry, action, condition = row.values()
        check_reference(source, entry)
        status = {
            "block": BLOCKED, "skip": NOT_STARTED, "exclude": EXCEPTION,
            "map": IN_PROGRESS, "resync": BLOCKED,
        }[action]
        transform = action == "map"
        yield [
            "DATA." + uid, label, fmt, scope, "class", "-", "-", "-", "-", entry, entry,
            "-", "storage class", "preferences" if transform else "-",
            "Preferences" if transform else "-", "reviewed rules" if transform else "-",
            "v1 validate" if transform else "none", action, condition, requirement,
            "qa/inventory/import_qt.rs" if transform else "source-policy", status,
        ]


def route(uid, requirement, name, subject, entry, consumer, acceptance, decision="port",
          visibility="source path", evidence="-", options="-", stand="-"):
    status = {
        "port": NOT_STARTED, "review": BLOCKED, "indirect": BLOCKED, "exclude": EXCEPTION,
        "hidden": EXCEPTION, "partial": IN_PROGRESS,
    }[decision]
    return [uid, requirement, name, subject, options, entry, consumer, visibility,
            acceptance, decision, status, evidence, stand, "-", "-", "-"]


def modules(source):
    inventoried = set()
    for row in local_table("modules.tsv"):
        name, feature, label, entry, consumer, decision, acceptance = row.values()
        require(name not in inventoried, "Duplicate module")
        inventoried.add(name)
        entry_line = check_reference(source, entry)
        if decision != "hidden" and consumer != "-":
            require(consumer in entry_line, f"Check module route {name} at {entry}")
        header = "extera/" + name + ".h"
        cpp = "extera/" + name + ".cpp"
        definition = header if cpp not in source.code else cpp
        visibility = {
            "hidden": "include only", "indirect": "indirect only",
        }.get(decision, "call site" if consumer != "-" else "include only, sensitive file not read")
        if consumer != "-":
            marker = re.compile(rf"\b{consumer}\b")
            hits = [(p, n) for p in (definition, header) for n, line in
                    enumerate(source.code[p].splitlines(), 1)
                    if marker.search(line) and not line.strip().startswith("//")]
            require(hits, "Missing symbol in module " + name)
            implementation = ref(*hits[0])
        else:
            implementation = "-"
        yield route("MOD." + name, feature, name, label, entry, implementation, acceptance,
                    decision, visibility, definition, consumer)
    expected = {Path(p).stem for p in source.files if p.startswith(SRC + "extera/")
                and p.endswith((".h", ".cpp"))}
    require(inventoried == expected, "Missing or unknown native module")


def methods(tl):
    for schema, kind, name, number, result, definition, call in tl:
        if kind != "method" or call == "-":
            continue
        group, _, action = name.rpartition(".")
        requirement = {
            "messages": "NET-04", "channels": "NET-09", "contacts": "F-01",
            "phone": "NET-08", "upload": "NET-06", "auth": "NET-01", "updates": "NET-03",
            "stories": "NET-07", "bots": "NET-09", "payments": "SEC-10",
            "langpack": "F-12", "folders": "NET-05", "account": "F-01", "users": "F-01",
        }.get(group, "ARCH-09")
        yield route(
            f"RPC.{schema}.{name}", requirement, group or "MTProto", action,
            call, definition, "exercise authorized call, result, denial, cancellation and retry",
            "review" if group in ("auth", "payments") else "port", "lexical native reference",
            schema + " TL", result,
        )


def section_rows(source):
    code = source.code[SECTIONS]
    refs = {m[2]: (m[1], lineno(code, m.start())) for m in re.finditer(
        r"case (\d+): return k(\w+)Meta;", code)}
    require(len(refs) == 14, "Settings section count changed")
    for m in re.finditer(
        r"const auto k(\w+)Meta = BuildHelper\(\{(.*?)\}, (Build\w+)\);", code, re.S
    ):
        name, metadata, builder = m.groups()
        require(name in refs, "Unregistered settings section")
        parent = re.search(r"\.parentId = (\w+)::Id", metadata)
        title = re.search(r"\.title = &tr::(\w+)", metadata)
        yield route(
            "PAGE." + name, "UI-14", "MawGram settings", name, ref(SECTIONS, refs[name][1]),
            source.locate(SECTIONS, rf"void {builder}\("),
            "open through parent, restore focus and persist controls", evidence=ref(SECTIONS, lineno(code, m.start())),
            options=(parent[1] if parent else "root") + " / " + (title[1] if title else builder),
        )


def shortcut_rows(source):
    path = "core/shortcuts.cpp"
    for i, line in enumerate(source.code[path].splitlines(), 1):
        m = re.match(r'\s*\{ u"(\w+)"_q\s*, Command::(\w+)', line)
        if m:
            yield route(
                "KEY." + m[1], "F-12", "Shortcuts", m[2], ref(path, 242), ref(path, i),
                "explicit binding, precedence, focus and conflicts on each OS",
                visibility="command map, binding may be absent", options=m[1],
            )


def sdk_rows(source):
    cpp = "extera/extera_plugins.cpp"
    host = "extera/python/extera_host.py"
    for i, line in enumerate(source.code[cpp].splitlines(), 1):
        m = re.search(r'\{ "(\w+)", (Native\w+), METH_(\w+),', line)
        if m:
            name, function, kind = m.groups()
            blocked = name.startswith("sbx_") or name in {
                "send_raw_request", "send_request", "webview_eval", "run_on_main"
            }
            yield route(
                "BRIDGE." + name, "SEC-06", "Python to C++", name,
                ref(cpp, i), source.locate(cpp, rf"\b{function}\("),
                "SEC-06 · no raw or privileged bridge" if blocked else
                "deny by default, check typed permission, account, rate and bounds",
                "exclude" if blocked else "review", "registered native entry", options=kind,
            )
    text = source.py[host]
    host_ast = ast.parse(text)
    methods = []
    for item in host_ast.body:
        if isinstance(item, ast.Assign) and any(getattr(t, "id", "") == "_METHODS" for t in item.targets):
            methods.append(item.value)
        if isinstance(item, ast.Expr) and isinstance(item.value, ast.Call):
            if ast.unparse(item.value.func) == "_METHODS.update":
                methods.append(item.value.args[0])
    require(len(methods) == 2, "Review plugin method table")
    for table in methods:
        for name, handler in zip(table.keys, table.values):
            key = name.value
            yield route(
                "HOST." + key, "SEC-06", "C++ to Python", key, ref(host, 1883),
                ref(host, handler.lineno),
                "isolate process, validate schema, enforce deadline and deny ambient authority",
                "review", "registered dispatch", options=getattr(handler, "id", "inline"),
            )


def python_files(source):
    imports = collections.defaultdict(set)
    for path, text in source.py.items():
        try:
            tree = ast.parse(text)
        except SyntaxError as error:
            raise ValueError("AST parse failed for " + path) from error
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                names = [obj.name for obj in node.names]
            elif isinstance(node, ast.ImportFrom):
                names = [node.module or "", *(obj.name for obj in node.names)]
            else:
                continue
            for name in names:
                if name:
                    imports[name.split(".")[-1]].add(ref(path, node.lineno))
    for path in sorted(source.py):
        name = Path(path).stem
        hits = sorted(i for i in imports[name] if not i.startswith(path + ":"))
        if name == "__init__":
            hits = []
        yield [path, source.files[SRC + path], str(len(source.py[path].splitlines())),
               hits[0] if hits else "-", "not imported by Oblique"]


def labels(source):
    path = "Telegram/Resources/langs/lang.strings"
    overlay = "extera/extera_lang.cpp"
    english = collections.defaultdict(list)
    russian = collections.defaultdict(list)
    for i, line in enumerate(source.texts[path].splitlines(), 1):
        key = re.match(r'\s*"(lng_[\w#]+)"\s*=', line)
        if key:
            english[key[1]].append(str(i))
    for i, line in enumerate(source.code[overlay].splitlines(), 1):
        key = re.match(r'\s*\{ "(lng_\w+)",', line)
        if key:
            russian[key[1]].append(str(i))
    for key in sorted(set(english) | set(russian)):
        if key.startswith(("lng_extera_", "lng_exd_", "lng_maw_")) or key in russian:
            yield [key, ",".join(english[key]) or "-", ",".join(russian[key]) or "-", "unmapped"]


def source_options(source):
    # Enumerate rather than infer available wallpapers, steps, or optimization settings.
    for selection, path, begin, end, count, requirement, description in (
        ("studio", "extera/maw_studio_bg.cpp", "kPresets = {{", "}};", 6, "UI-11", "procedural shader"),
        ("live", "extera/maw_live_wallpapers.cpp", "kItems = {{", "}};", 21, "UI-11", "external catalog item"),
        ("onboarding", "extera/maw_onboarding.cpp", "kSteps = {{", "}};", 16, "UI-13", "onboarding step"),
    ):
        text = source.code[path]
        start = text.index(begin)
        body = text[start:text.index(end, start)]
        entries = list(re.finditer(r'\{\s*"([^"]+)"\s*,\s*"([^"]+)"', body))
        require(len(entries) == count, "Source item count changed")
        for i, m in enumerate(entries, 1):
            location = ref(path, lineno(text, start + m.start()))
            # Do not include URLs, account identifiers or service-specific IDs.
            yield route(
                f"OPT.{selection}.{i:02}", requirement, description, m[1], location,
                {"studio": "extera/maw_studio_bg.cpp:1692", "live": "extera/maw_live_wallpapers.cpp:109",
                 "onboarding": "extera/maw_onboarding.cpp:388"}[selection],
                {"studio": "GPU and fallback, suspend and switch",
                 "live": "check rights, consent, decode and cache eviction",
                 "onboarding": "navigate or skip without hidden actions"}[selection],
                "indirect" if selection == "live" else "port",
                "catalog entry" if selection == "live" else "source path", evidence=location,
                options=m[2] if selection == "studio" else str(i),
            )
    path = "extera/maw_optimization.cpp"
    code = source.code[path]
    cases = list(re.finditer(r"case (\d): // [^\n]+\n(.*?)break;", code[code.index("void ApplyProfile("):], re.S))
    require(len(cases) == 4, "Optimization options changed")
    for label, case in zip(("Ultra", "Balance", "WeakPC", "Turbo"), cases):
        changes = re.findall(r'cfg\.set(?:Bool|Int)\(u"(\w+)"_q, (\w+)\)', case[2])
        yield route(
            "OPT.quality." + label, "PERF-05", "Optimization profile", label,
            "settings/sections/settings_extera.cpp:5878",
            ref(path, lineno(code, code.index("void ApplyProfile(") + case.start())),
            "explicit selection, independent memory and quality comparisons",
            options=",".join(k + "=" + v for k, v in changes),
        )
