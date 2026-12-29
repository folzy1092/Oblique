"""Single-architecture macOS development bundles. No developer key or notarization."""
from datetime import datetime, timezone
import plistlib
import re
import shutil

from common import check_executable, digest, output, require, run
from identity import APP_ID, png


def info(build):
    return {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleDisplayName": "Oblique",
        "CFBundleExecutable": "oblique",
        "CFBundleIconFile": "Oblique.icns",
        "CFBundleIdentifier": APP_ID,
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "Oblique",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": build.numeric,
        "CFBundleVersion": datetime.fromtimestamp(build.epoch, timezone.utc).strftime("%Y.%m.%d"),
        "LSApplicationCategoryType": "public.app-category.social-networking",
        "NSHighResolutionCapable": True,
        "NSHumanReadableCopyright": "Oblique Rust port by @matveykurtov and @cocainemodel",
        "NSCameraUsageDescription": "Show your video when you turn on the camera in a call.",
        "NSMicrophoneUsageDescription": "Send audio when you enable the microphone in a call.",
        "ObliqueDevelopmentVersion": build.version,
        "ObliqueSourceCommit": build.commit,
    }


def package(build, binary, docs, work, out):
    require(build.platform == "macos-arm64", "Apple Silicon only")
    arch = "arm64"
    require(output("lipo", "-archs", binary) == arch, "Wrong Mach-O architecture")
    libraries = [line.strip().split(" (")[0] for line in output("otool", "-L", binary).splitlines()[1:]]
    require(all(lib.startswith(("/System/Library/", "/usr/lib/")) for lib in libraries),
            "Unexpected non-system library in macOS bundle")
    image = work / "image"
    app = image / "Oblique.app"
    contents = app / "Contents"
    resources = contents / "Resources"
    exe = contents / "MacOS/oblique"
    exe.parent.mkdir(parents=True)
    shutil.copy2(binary, exe)
    shutil.copytree(docs, resources / "Notices")
    iconset = work / "Oblique.iconset"
    iconset.mkdir()
    for size in (16, 32, 128, 256, 512):
        (iconset / f"icon_{size}x{size}.png").write_bytes(png(size))
        (iconset / f"icon_{size}x{size}@2x.png").write_bytes(png(size * 2))
    run("iconutil", "-c", "icns", iconset, "-o", resources / "Oblique.icns")
    plist = info(build)
    minimum = re.search(r"^\s*minos\s+([0-9.]+)", output("otool", "-l", exe), re.M)
    if minimum:
        plist["LSMinimumSystemVersion"] = minimum[1]
    (contents / "Info.plist").write_bytes(plistlib.dumps(plist))
    run("plutil", "-lint", contents / "Info.plist")
    # An ad-hoc local seal is necessary for arm64. This confers no developer identity.
    run("codesign", "--force", "--sign", "-", "--timestamp=none", app)
    run("codesign", "--verify", "--strict", app)
    check_executable(exe)
    run("ditto", "-c", "-k", "--keepParent", app, out / f"{build.prefix}.app.zip")
    dmg = out / f"{build.prefix}.dmg"
    run("hdiutil", "create", "-fs", "HFS+", "-format", "UDZO", "-volname", "Oblique",
        "-srcfolder", image, dmg)
    run("hdiutil", "verify", dmg)
    mount = work / "mount"
    mount.mkdir()
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, dmg)
    try:
        run("codesign", "--verify", "--strict", mount / app.name)
        require(digest(mount / exe.relative_to(image)) == digest(exe), "DMG payload mismatch")
    finally:
        run("hdiutil", "detach", mount)
    return {"xcode": output("xcodebuild", "-version"), "libraries": libraries,
            "adhoc_executable_sha256": digest(exe), "bundle_version": plist["CFBundleVersion"]}
