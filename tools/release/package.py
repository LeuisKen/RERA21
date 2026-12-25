"""Stage, archive, extract and smoke-test the native client on the target OS."""

import json
import os
import platform
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
PROFILES = {"RA2": ("language", "ra2", "multi"), "Yuri": ("langmd", "ra2md", "multimd")}
SYSTEM = {"darwin": "macos", "win32": "windows", "linux": "linux"}[sys.platform]
EXT = ".exe" if SYSTEM == "windows" else ""


def command(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def version():
    metadata = command("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1",
                       cwd=ROOT, stdout=subprocess.PIPE)
    packages = json.loads(metadata.stdout)["packages"]
    versions = {p["version"] for p in packages}
    if len(versions) != 1 or not re.fullmatch(r"\d+\.\d+\.\d+", next(iter(versions))):
        raise ValueError("Workspace packages must share a stable version")
    return versions.pop()


def mac_icon(work):
    icons = work / "AppIcon.iconset"
    icons.mkdir()
    for size in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            name = f"icon_{size}x{size}" + ("@2x" if scale == 2 else "") + ".png"
            dim = str(size * scale)
            command("sips", "-z", dim, dim, ROOT / "crates/desktop/branding/Icon.png",
                    "--out", icons / name, stdout=subprocess.DEVNULL)
    command("iconutil", "-c", "icns", icons)
    return work / "AppIcon.icns"


def launcher(folder, profile):
    name = f"RERA21-{profile}{EXT}"
    if SYSTEM == "macos":
        return folder / f"RERA21 {profile}.app" / "Contents/MacOS" / name
    return folder / name


def stage(work, folder, binary, number):
    folder.mkdir()
    shutil.copyfile(ROOT / "LICENSE", folder / "LICENSE.txt")
    shutil.copyfile(ROOT / "tools/release/PLAY.txt", folder / "PLAY.txt")
    icon = mac_icon(work) if SYSTEM == "macos" else None
    for profile in PROFILES:
        exe = launcher(folder, profile)
        exe.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(binary, exe)
        if icon:
            contents = exe.parent.parent
            (contents / "Resources").mkdir()
            shutil.copy2(icon, contents / "Resources")
            info = {
                "CFBundleName": f"RERA21 {profile}",
                "CFBundleIdentifier": "com.ra2web.rera21." + profile.lower(),
                "CFBundleExecutable": exe.name,
                "CFBundlePackageType": "APPL",
                "CFBundleIconFile": icon.name,
                "CFBundleVersion": number,
                "CFBundleShortVersionString": number,
                "NSHighResolutionCapable": True,
            }
            (contents / "Info.plist").write_bytes(plistlib.dumps(info))
            command("codesign", "--force", "--sign", "-", contents.parent)


def archive(folder, dest, extracted):
    if SYSTEM == "macos":
        package = Path(str(dest) + ".dmg")
        command("hdiutil", "create", "-volname", "RERA21", "-srcfolder", folder,
                "-format", "UDZO", "-ov", package)
        mount = extracted.parent / "mounted"
        mount.mkdir()
        command("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen",
                "-mountpoint", mount, package)
        try:
            for file in folder.iterdir():
                command("ditto", mount / file.name, extracted / file.name)
        finally:
            command("hdiutil", "detach", mount)
    else:
        fmt = "zip" if SYSTEM == "windows" else "gztar"
        package = shutil.make_archive(str(dest), fmt, folder.parent, folder.name)
        shutil.unpack_archive(package, extracted.parent)
    return package


def smoke(folder, work, number):
    # Exercise both launchers from an unrelated working directory. Each one
    # only has the three archives for its own profile available during its run.
    env = dict(os.environ, RERA21_AUDIO="silent", RERA21_CONFIG_DIR=str(work / "config"))
    for key in ("RERA21_PROFILE", "RERA21_ASSETS"):
        env.pop(key, None)
    for profile, packs in PROFILES.items():
        exe = launcher(folder, profile)
        if SYSTEM == "macos":
            command("codesign", "--verify", "--strict", "--deep", exe.parents[2])
        out = command(exe, "--version", cwd=work, env=env, stdout=subprocess.PIPE, timeout=30)
        if out.stdout.decode().strip() != f"RERA21 v{number}":
            raise ValueError("Executable version does not match workspace")
        assets = folder / "game"
        assets.mkdir()
        for pack in packs:
            # One anonymous single-byte entry. No external game data.
            (assets / (pack + ".mix")).write_bytes(struct.pack("<HIIIIB", 1, 1, 1, 0, 1, 0))
        png = work / f"{profile}.png"
        command(exe, "--offscreen", "--frames", "2", "--snapshot", png,
                cwd=work, env=env, timeout=60)
        if not png.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"):
            raise ValueError("Invalid snapshot")
        shutil.rmtree(assets)
        print(f"{profile} v{number} offscreen launch passed")


def main():
    number = version()
    if sys.argv[1:] == ["--version"]:
        print(number)
        return
    arch = {"amd64": "x64", "x86_64": "x64", "arm64": "arm64"}[platform.machine().lower()]
    target = f"{SYSTEM}-{arch}"
    if sys.argv[1:] != [target]:
        raise ValueError(f"Expected native build for {target}")
    binary = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release" / ("rera21-desktop" + EXT)
    dist = ROOT / "artifacts/packages"
    dist.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        folder = work / "RERA21"
        stage(work, folder, binary, number)
        extracted = work / "unpacked" / folder.name
        extracted.parent.mkdir()
        package = archive(folder, dist / f"RERA21-v{number}-{target}", extracted)
        smoke(extracted, work, number)
        print(package)


if __name__ == "__main__":
    main()
