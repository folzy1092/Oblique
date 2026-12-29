"""Ubuntu/Debian development package and a relocatable archive of its usr tree."""
import gzip
import json
import os
import shutil
import subprocess
import tarfile

from common import check_executable, digest, output, require, run
from identity import APP_ID, REPOSITORY, png

# glutin, winit and the clipboard code load these dynamically.
DYNAMIC = (
    "libegl1", "libgl1", "libwayland-client0", "libwayland-cursor0", "libwayland-egl1",
    "libx11-6", "libx11-xcb1", "libxcursor1", "libxi6", "libxkbcommon0",
    "libxkbcommon-x11-0", "libxrandr2", "libfontconfig1",
)


def tarball(usr, destination, epoch):
    with destination.open("xb") as raw, gzip.GzipFile(
        fileobj=raw, filename="", mode="wb", mtime=epoch
    ) as zipped, tarfile.open(fileobj=zipped, mode="w|") as archive:
        for entry in [usr, *sorted(usr.rglob("*"))]:
            require(not entry.is_symlink(), "Unexpected symbolic link")
            path = "Oblique" if entry == usr else "Oblique/" + entry.relative_to(usr).as_posix()
            info = archive.gettarinfo(str(entry), arcname=path)
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mtime = epoch
            if entry.is_dir():
                archive.addfile(info)
            else:
                with entry.open("rb") as handle:
                    archive.addfile(info, handle)


def package(build, binary, docs, work, out):
    require(output("dpkg", "--print-architecture") == "amd64", "Expected amd64 dpkg")
    package_root = work / "debian/oblique"
    usr = package_root / "usr"
    exe = usr / "bin/oblique"
    exe.parent.mkdir(parents=True)
    shutil.copyfile(binary, exe)
    documentation = usr / "share/doc/oblique"
    shutil.copytree(docs, documentation)
    shutil.copyfile(docs / "THIRD_PARTY_NOTICES.md", documentation / "copyright")
    desktop = usr / f"share/applications/{APP_ID}.desktop"
    desktop.parent.mkdir(parents=True)
    desktop.write_text(f"""[Desktop Entry]
Type=Application
Name=Oblique
Comment=Unofficial Telegram client (unsigned development build)
Comment[ru]=Неофициальный клиент Telegram (тестовая сборка без подписи)
Exec=oblique
Icon={APP_ID}
StartupWMClass={APP_ID}
Terminal=false
Categories=Network;InstantMessaging;
""", encoding="utf-8")
    run("desktop-file-validate", desktop)
    for size in (16, 32, 48, 64, 128, 256, 512):
        path = usr / f"share/icons/hicolor/{size}x{size}/apps/{APP_ID}.png"
        path.parent.mkdir(parents=True)
        path.write_bytes(png(size))
    for path in [package_root, *package_root.rglob("*")]:
        path.chmod(0o755 if path.is_dir() or path == exe else 0o644)

    # Ask dpkg for the actual minimum versions required by imported ELF symbols.
    (work / "debian/control").write_text(
        "Source: oblique\n\nPackage: oblique\nArchitecture: amd64\n", encoding="ascii")
    generated = output("dpkg-shlibdeps", "-O", "-e" + str(exe.relative_to(work)), cwd=work)
    require(generated.startswith("shlibs:Depends="), "Missing native ELF dependencies")
    dependencies = generated.partition("=")[2].split(", ")
    names = {s.partition(" ")[0] for s in dependencies}
    dependencies.extend(name for name in DYNAMIC if name not in names)
    sbom = json.loads((docs / "SBOM.cdx.json").read_bytes())
    if any(item["name"] == "oxideav-sysaudio" for item in sbom["components"]):
        dependencies.append("libasound2t64 | libasound2")
    installed = sum((p.stat().st_size + 1023) // 1024 if p.is_file() else 1
                    for p in usr.rglob("*"))
    control = package_root / "DEBIAN/control"
    control.parent.mkdir()
    control.parent.chmod(0o755)
    control.write_text(f"""Package: oblique
Version: {build.deb_version}
Architecture: amd64
Maintainer: Oblique developers (@matveykurtov and @cocainemodel)
Homepage: {REPOSITORY}
Section: net
Priority: optional
Installed-Size: {installed}
Depends: {', '.join(dependencies)}
Recommends: xdg-desktop-portal, default-dbus-session-bus | dbus-session-bus
Description: Unofficial Telegram client for desktop (unsigned development build)
 Independent Rust client. Use synthetic test profiles only.
""", encoding="ascii")
    control.chmod(0o644)
    deb = out / f"{build.prefix}.deb"
    subprocess.run(["dpkg-deb", "--build", "--root-owner-group", "-Zxz", "-z6", package_root, deb],
                   check=True, env={**os.environ, "SOURCE_DATE_EPOCH": str(build.epoch)})
    for field, expected in (("Package", "oblique"), ("Architecture", "amd64"),
                            ("Version", build.deb_version)):
        require(output("dpkg-deb", "--field", deb, field) == expected, "Invalid Debian metadata")
    extracted = work / "extracted"
    run("dpkg-deb", "--extract", deb, extracted)
    require(digest(extracted / "usr/bin/oblique") == digest(binary), "Debian payload mismatch")
    check_executable(extracted / "usr/bin/oblique")
    tarball(usr, out / f"{build.prefix}.tar.gz", build.epoch)
    return {"dpkg": output("dpkg-deb", "--version").splitlines()[0],
            "depends": dependencies, "installed_kib": installed, "deb_version": build.deb_version}
