#!/usr/bin/env python3
"""Run isolated upstream fixtures on Linux. No mode opens an existing profile."""

import argparse
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

from source import CONFIG, PRESETS, ROOT, SRC, Snapshot, require

HERE = Path(__file__).resolve().parent


def run(command, **options):
    return subprocess.run(command, check=True, timeout=300, **options)


def capture(command):
    return run(command, text=True, stdout=subprocess.PIPE).stdout


def sandbox(directory, binary, *args):
    # Fail closed if namespaces are unavailable. The old plugin test uses a fixed
    # temporary folder and must only see a disposable /tmp on an isolated mount.
    return subprocess.run([
        "bwrap", "--die-with-parent", "--new-session", "--unshare-all", "--clearenv",
        "--ro-bind", "/usr", "/usr", "--symlink", "usr/lib", "/lib",
        "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/bin", "/bin",
        "--ro-bind", directory, "/fixture", "--tmpfs", "/tmp", "--dev", "/dev",
        "--proc", "/proc", "--setenv", "LANG", "C.UTF-8", "--setenv", "PATH", "/usr/bin",
        "--setenv", "TMPDIR", "/tmp", "--setenv", "HOME", "/tmp", "--chdir", "/fixture",
        *args, "/fixture/" + binary,
    ], timeout=60, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)


def qt_flags(root, gui):
    packages = ["Qt6Core"] + (["Qt6Gui", "Qt6Network"] if gui else [])
    if root:
        root = root.resolve(strict=True)
        return ["-I" + str(root), *["-I" + str(root / qt.replace("Qt6", "Qt")) for qt in packages],
                *["-l:lib" + qt + ".so.6" for qt in packages]]
    return shlex.split(capture(["pkg-config", "--cflags", "--libs", *packages]))


def compile_cpp(root, source, output, flags):
    run(["c++", "-std=c++20", "-fPIC", "-I.", source, *flags, "-UNDEBUG", "-o", output],
        cwd=root)


def branch_test(snapshot, root, headers):
    (root / "extera").mkdir()
    for file in ("tests/test_external_supporter_badges.cpp", SRC + "extera/maw_external_supporters.h"):
        (root / file.removeprefix(SRC).removeprefix("tests/")).write_text(
            snapshot.arrows[file], encoding="utf-8")
    compile_cpp(root, "test_external_supporter_badges.cpp", "arrows", qt_flags(headers, True))
    result = sandbox(root, "arrows")
    require(result.returncode == 0 and b"8 vector rendering cases passed" in result.stdout,
            "The optional supporter arrow test failed or did not execute")
    print("Upstream branch: parser, fake network lifecycle and eight arrow render cases passed")


def plugin_test(snapshot, root):
    for file, body in snapshot.py.items():
        if not file.startswith("extera/python/"):
            continue
        target = root / SRC / file
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(body, encoding="utf-8")
    test = "test_extera_plugins.cpp"
    (root / test).write_text(snapshot.texts["tests/" + test], encoding="utf-8")
    flags = shlex.split(capture(["python3-config", "--includes", "--embed", "--ldflags"]))
    compile_cpp(root, test, "plugin-test", flags)
    python = Path(capture(["python3-config", "--prefix"]).strip()).resolve(strict=True)
    require(python not in (Path("/"), Path.home()), "Use a dedicated Python prefix")
    result = sandbox(root, "plugin-test", "--ro-bind", python, "/runtime",
                     "--setenv", "PYTHONHOME", "/runtime",
                     "--setenv", "PYTHONDONTWRITEBYTECODE", "1",
                     "--setenv", "LD_LIBRARY_PATH", "/runtime/lib")
    if b"UNKNOWN_SOURCE" in result.stdout and b"hookRes.find" in result.stdout:
        raise SystemExit("Upstream plugin test failed: UNKNOWN_SOURCE, assertion at line 193")
    require(result.returncode == 0 and b"ALL TESTS PASSED" in result.stdout, "Plugin test did not pass")
    print("Upstream synthetic plugin fixture passed")


def fragment(text, start, end):
    first = text.index(start)
    last = text.index(end, first)
    return text[first:last]


def writer_code(snapshot):
    config = snapshot.code[CONFIG]
    sync = snapshot.code["extera/exd_settings_sync.cpp"]
    presets = snapshot.code[PRESETS]
    parts = {
        "DECLARATION": fragment(snapshot.code["extera/extera_config.h"], "class Config final", "void InstallCrashDumps"),
        "CONFIG": (
            fragment(config, "namespace Extera {", "rpl::producer<bool> Config::boolChanges")
            + fragment(config, "QByteArray Config::exportJson()", "bool IsBoolKey(")
            + fragment(config, "QString String(const QString &key)", "const QStringList &GhostKeys(")
        ),
        "PRESET_LIMITS": fragment(sync, "constexpr auto kMaxPresetCount", "constexpr auto kAutoSyncDelay"),
        "PRESET_FILTER": fragment(sync, "[[nodiscard]] bool IsLocalKey", "[[nodiscard]] bool AreValidPresets"),
        "PRESET_IO": fragment(sync, "[[nodiscard]] QString PresetsPath()", "void WithBot("),
        "PRESET_SAVE": fragment(sync, "void SavePreset(", "bool ApplyPreset("),
        "RULES": fragment(presets, "enum class ValueKind", "[[nodiscard]] bool IsRussianUi"),
        "EXPORT": fragment(presets, "QJsonObject ExportCurrentSafe()", "QStringList DescribeChanges"),
        "PRESET_ENVELOPE": fragment(presets[presets.index("void ShowExportPresetBox("):],
                                    "const auto payload = QJsonObject{", "box->closeBox()"),
    }
    body = (HERE / "qt_writer.cpp.in").read_text(encoding="utf-8")
    for label, part in parts.items():
        marker = "@" + label + "@"
        require(body.count(marker) == 1, "Missing writer insertion point")
        body = body.replace(marker, part)
    return body


def importer(project, root):
    cargo = Path.home() / ".cargo" / "bin" / "cargo"
    rustc = cargo.with_name("rustc")
    output = run([
        cargo, "build", "--locked", "--offline", "--message-format=json-render-diagnostics",
        "--package", "oblique-migration", "--lib",
    ], cwd=project, stdout=subprocess.PIPE, text=True)
    artifacts = [(msg["target"]["name"], Path(name)) for raw in output.stdout.splitlines()
                 for msg in [json.loads(raw)] if msg["reason"] == "compiler-artifact"
                 for name in msg["filenames"]]
    library = next(p for k, p in artifacts if k == "oblique_migration" and p.suffix == ".rlib")
    paths = sorted({p.parent for _, p in artifacts if p.suffix in (".so", ".rlib", ".rmeta")})
    run([rustc, "--edition=2024", HERE / "import_qt.rs",
         *[f"-Ldependency={p}" for p in paths],
         "--extern", f"oblique_migration={library}", "-o", root / "import"], cwd=project)


def qt_test(snapshot, root, headers, project):
    (root / "writer.cpp").write_text(writer_code(snapshot), encoding="utf-8")
    compile_cpp(root, "writer.cpp", "writer", qt_flags(headers, False))
    with tempfile.TemporaryDirectory(prefix="qt-output-") as output:
        wrote = sandbox(root, "writer", "--bind", output, "/out")
        require(wrote.returncode == 0, "Qt writer did not complete")
        importer(project, root)
        imported = sandbox(root, "import", "--ro-bind", output, "/qt")
        if imported.returncode:
            # Only assertion line locations are needed to reproduce this.
            import re
            site = re.findall(rb"import_qt.rs:\d+:\d+", imported.stdout)
            raise RuntimeError(f"Rust import probe failed at {site}")
        require(b"four styles" in imported.stdout, "Rust import verification did not run")
        print(imported.stdout.decode().strip())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["arrows", "plugins", "qt"])
    parser.add_argument("repo", type=Path)
    parser.add_argument("--qt-include", type=Path, help="Qt 6 include tree matching the installed runtime")
    parser.add_argument("--project", type=Path, default=ROOT)
    args = parser.parse_args()
    require(shutil.which("bwrap"), "bwrap is required. Do not run unisolated")
    snapshot = Snapshot(args.repo)
    with tempfile.TemporaryDirectory(prefix="oblique-test-") as directory:
        root = Path(directory)
        if args.mode == "arrows":
            branch_test(snapshot, root, args.qt_include)
        elif args.mode == "plugins":
            plugin_test(snapshot, root)
        else:
            qt_test(snapshot, root, args.qt_include, args.project.resolve(strict=True))


if __name__ == "__main__":
    main()
