"""Build application resources and a per-user Windows Installer database with WiX 3."""
import os
from pathlib import Path
import shutil
import zipfile

from common import ROOT, check_executable, digest, output, require, run
from identity import ico


def compiler_path():
    bins = Path(os.environ["ProgramFiles(x86)"]) / "Windows Kits/10/bin"
    candidates = list(bins.glob("10.*/x64/rc.exe"))
    require(candidates, "Install the Windows SDK x64 resource compiler")
    return max(candidates, key=lambda p: tuple(map(int, p.parents[1].name.split("."))))


def resources(build, work):
    (work / "Oblique.ico").write_bytes(ico())
    numbers = build.numeric.replace(".", ",") + "," + str(build.revision)
    rc = f'''1 ICON "Oblique.ico"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x2L
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Oblique developers"
            VALUE "FileDescription", "Oblique (unsigned development build)"
            VALUE "FileVersion", "{build.version}"
            VALUE "InternalName", "oblique"
            VALUE "OriginalFilename", "oblique.exe"
            VALUE "ProductName", "Oblique"
            VALUE "ProductVersion", "{build.version} ({build.commit})"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
'''
    (work / "Oblique.rc").write_text(rc, encoding="ascii")
    run(compiler_path(), "/nologo", "/fo", "Oblique.res", "Oblique.rc", cwd=work)
    return work / "Oblique.res"


def license_rtf(text):
    escaped = text.replace("\\", "\\\\").replace("{", "\\{").replace("}", "\\}")
    return r"{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\f0\fs18 " + escaped.replace(
        "\n", "\\line\n") + "}"


def package(build, binary, docs, work, out):
    payload = work / "payload"
    shutil.copytree(docs, payload)
    exe = payload / "oblique.exe"
    shutil.copyfile(binary, exe)
    check_executable(exe)
    archive = out / f"{build.prefix}-portable.zip"
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as portable:
        for path in sorted(payload.iterdir()):
            portable.write(path, f"Oblique/{path.name}")
    with zipfile.ZipFile(archive) as portable:
        require(portable.testzip() is None, "Corrupt portable ZIP")
        exported = Path(portable.extract("Oblique/oblique.exe", work / "zip"))
        require(digest(exported) == digest(binary), "Portable executable mismatch")

    wix = Path(os.environ.get("WIX", Path(os.environ["ProgramFiles(x86)"]) / "WiX Toolset v3.14"))
    candle, light = wix / "bin/candle.exe", wix / "bin/light.exe"
    require(candle.is_file() and light.is_file(), "Install WiX Toolset 3.14.1 or set WIX")
    (work / "License.rtf").write_text(license_rtf((docs / "LICENSE").read_text(encoding="utf-8")),
                                      encoding="ascii")
    run(candle, "-nologo", "-arch", "x64", f"-dVersion={build.version}",
        f"-dMsiVersion={build.msi_version}", f"-dCommit={build.commit}",
        "-out", "Oblique.wixobj", ROOT / "packaging/oblique.wxs", cwd=work)
    # Keep ICE validation enabled. The installer owns no profile files or protocol handlers.
    run(light, "-nologo", "-ext", "WixUIExtension", "-out",
        out / f"{build.prefix}-setup.msi", "-pdbout", work / "Oblique.wixpdb",
        "Oblique.wixobj", cwd=work)
    return {"wix": output(candle, "-?").splitlines()[0], "msi_version": build.msi_version,
            "sdk": compiler_path().parents[1].name}
