"""Stage, archive, extract and smoke-test the native client on the target OS."""

import base64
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
import time
from pathlib import Path
from urllib.parse import urlsplit


ROOT = Path(__file__).resolve().parents[2]
BASE_PACKS = ("language", "ra2", "multi")
PROFILES = {"RA2": BASE_PACKS, "Yuri": BASE_PACKS + ("langmd", "ra2md", "multimd")}
SYSTEM = {"darwin": "macos", "win32": "windows", "linux": "linux"}[sys.platform]
EXT = ".exe" if SYSTEM == "windows" else ""


def command(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def check_catalog():
    """Fail packaging early on a partial configuration, without contacting the provider."""
    url = os.environ.get("RERA21_RESOURCE_CATALOG_URL", "")
    public_key = os.environ.get("RERA21_RESOURCE_PUBLIC_KEY", "")
    channel = os.environ.get("RERA21_RESOURCE_CHANNEL", "") or "stable"
    if not url and not public_key:
        if release_tag() and os.environ.get("GITHUB_REPOSITORY", "").lower() == "ra2web/rera21":
            sys.exit("Official releases require a resource catalog URL and public key.")
        return
    try:
        parsed = urlsplit(url)
        valid = (url.isascii() and parsed.scheme == "https" and parsed.hostname
                 and parsed.username is None and parsed.port != 0
                 and not re.search(r"[\\#\x00-\x20\x7f]", url))
    except ValueError:
        valid = False
    if not valid:
        sys.exit("Provide a direct HTTPS RERA21_RESOURCE_CATALOG_URL without credentials.")
    try:
        key = base64.b64decode(public_key, validate=True)
    except ValueError:
        key = b""
    if len(key) != 32 or not any(key) or base64.b64encode(key).decode() != public_key:
        sys.exit("RERA21_RESOURCE_PUBLIC_KEY must contain one Base64-encoded Ed25519 public key.")
    if not re.fullmatch(r"[A-Za-z0-9._-]{1,64}", channel):
        sys.exit("Invalid RERA21_RESOURCE_CHANNEL.")


def release_tag():
    tag = os.environ.get("RERA21_RELEASE_VERSION", "")
    if tag and not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise ValueError("RERA21_RELEASE_VERSION must be a vX.Y.Z tag")
    return tag


def version():
    tag = release_tag()
    if tag:
        return tag[1:]
    metadata = command("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1",
                       cwd=ROOT, stdout=subprocess.PIPE)
    packages = json.loads(metadata.stdout)["packages"]
    versions = {p["version"] for p in packages}
    if len(versions) != 1 or not re.fullmatch(r"\d+\.\d+\.\d+", next(iter(versions))):
        raise ValueError("Workspace packages must share a stable version")
    return versions.pop()


def build_id():
    tag = release_tag()
    if tag:
        return tag
    commit = os.environ.get("GITHUB_SHA") or subprocess.check_output(
        ["git", "rev-parse", "--verify", "HEAD"], cwd=ROOT, text=True).strip()
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", commit):
        raise ValueError("Expected a full Git commit ID")
    return commit[:8]


def check_tag(runs):
    """Bind the pushed tag and the most recent main check to this checkout."""
    tag = release_tag()
    if not tag:
        raise ValueError("Missing release tag")
    commit = os.environ["GITHUB_SHA"]

    def resolve(ref):
        return command("git", "rev-parse", "--verify", ref + "^{commit}",
                       stdout=subprocess.PIPE, text=True).stdout.strip()

    if resolve("HEAD") != commit or resolve(f"refs/tags/{tag}") != commit:
        raise ValueError("Release tag and checkout must match the workflow commit")
    if subprocess.run(["git", "merge-base", "--is-ancestor", commit, "refs/remotes/origin/main"]).returncode:
        raise ValueError("Tag a commit that is already on main")
    run = next(iter(runs["workflow_runs"]), {})
    if (run.get("event") != "push" or run.get("head_branch") != "main"
            or run.get("head_sha") != commit or run.get("status") != "completed"
            or run.get("conclusion") != "success"):
        raise ValueError("Repository checks for this commit on main must pass before release")


def mac_icon(work):
    icons = work / "AppIcon.iconset"
    icons.mkdir()
    for size in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            name = f"icon_{size}x{size}" + ("@2x" if scale == 2 else "") + ".png"
            dim = str(size * scale)
            command("sips", "-z", dim, dim, ROOT / "crates/engine-core/branding/Icon.png",
                    "--out", icons / name, stdout=subprocess.DEVNULL)
    command("iconutil", "-c", "icns", icons)
    return work / "AppIcon.icns"


def launcher(folder, profile):
    name = f"RERA21-{profile}{EXT}"
    if SYSTEM == "macos":
        return folder / f"RERA21 {profile}.app" / "Contents/MacOS" / name
    return folder / name


def stage(work, folder, binary, label):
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
                "CFBundleVersion": os.environ.get("GITHUB_RUN_NUMBER", "1"),
                "NSHighResolutionCapable": True,
                "NSLocalNetworkUsageDescription": "Find, join and host RERA21 matches on your local network. 在局域网内查找、加入或创建游戏房间。",
            }
            if label.startswith("v"):
                info["CFBundleVersion"] = info["CFBundleShortVersionString"] = label[1:]
            (contents / "Info.plist").write_bytes(plistlib.dumps(info))
            command("codesign", "--force", "--sign", "-", contents.parent)


def create_dmg(folder, package):
    """Retry only a busy disk image, never signing or launcher checks."""
    env = dict(os.environ, LC_ALL="C")
    for delay in (1, 2, 4, None):
        result = subprocess.run(
            ["hdiutil", "create", "-volname", "RERA21", "-srcfolder", folder,
             "-format", "UDZO", "-ov", package],
            env=env, stderr=subprocess.PIPE, text=True, errors="replace")
        sys.stderr.write(result.stderr)
        if result.returncode == 0:
            return
        if delay is None or "hdiutil: create failed - Resource busy" not in result.stderr.splitlines():
            result.check_returncode()
        print(f"Retrying DMG creation in {delay}s", file=sys.stderr, flush=True)
        time.sleep(delay)


def archive(folder, dest, extracted):
    if SYSTEM == "macos":
        package = Path(str(dest) + ".dmg")
        create_dmg(folder, package)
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


def smoke(folder, work, label):
    # Exercise each launcher with only its required archives and no saved roots.
    env = dict(os.environ, RERA21_AUDIO="silent")
    for key in ("RERA21_PROFILE", "RERA21_ASSETS", "RERA21_RELEASE_VERSION", "GITHUB_SHA"):
        env.pop(key, None)
    for profile, packs in PROFILES.items():
        env["RERA21_CONFIG_DIR"] = str(work / "config" / profile)
        exe = launcher(folder, profile)
        if SYSTEM == "macos":
            command("codesign", "--verify", "--strict", "--deep", exe.parents[2])
        out = command(exe, "--version", cwd=work, env=env, stdout=subprocess.PIPE, timeout=30)
        if out.stdout.decode().strip() != f"RERA21 {label}":
            raise ValueError(f"Executable does not match expected build {label}")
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
        print(f"{profile} {label} offscreen launch passed")


def main():
    if sys.argv[1:] == ["--check-tag"]:
        check_tag(json.load(sys.stdin))
        return
    if sys.argv[1:] == ["--check-catalog"]:
        check_catalog()
        return
    if sys.argv[1:] == ["--version"]:
        print(version())
        return
    label = build_id()
    if sys.argv[1:] == ["--build-id"]:
        print(label)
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
        stage(work, folder, binary, label)
        extracted = work / "unpacked" / folder.name
        extracted.parent.mkdir()
        package = archive(folder, dist / f"RERA21-{label}-{target}", extracted)
        smoke(extracted, work, label)
        print(package)


if __name__ == "__main__":
    main()
