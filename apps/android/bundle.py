"""Privately package a flat, explicit MIX selection for Android device testing."""

import hashlib
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET
import zipfile


def prepare(source, output):
    source = source.resolve(strict=True)
    if output.is_symlink() or output.is_dir():
        sys.exit("Unsafe output")
    output = output.resolve()
    repo = Path(__file__).resolve().parents[2]
    if repo in source.parents or repo == source or repo in output.parents:
        sys.exit("Keep bundle input and output outside the checkout")
    if not source.is_dir() or output.suffix != ".apk" or not output.parent.is_dir():
        sys.exit("Expected a bundle directory and an APK path in an existing directory")
    android = "http://schemas.android.com/apk/res/android"
    ET.register_namespace("android", android)
    ns = "{" + android + "}"
    manifest = ET.parse("AndroidManifest.xml")
    app = manifest.find("application")
    native = app.find("activity")
    launcher = ET.SubElement(app, "activity", native.attrib.copy())
    launcher.set(ns + "name", ".BundleActivity")
    native.set(ns + "exported", "false")
    intent = native.find("intent-filter")
    native.remove(intent)
    launcher.append(intent)
    ET.dump(manifest.getroot())


def append(source, target):
    paths = sorted(source.iterdir())
    names = set()
    for path in paths:
        name = path.name.lower()
        if (not re.fullmatch(r"[a-z0-9_-]{1,100}\.mix", name) or name in names
                or path.is_symlink() or not path.is_file()
                or not 0 < path.stat().st_size <= 1 << 30):
            sys.exit(f"Unexpected bundle entry: {path.name}")
        names.add(name)
    if not {"ra2.mix", "language.mix", "multi.mix"} <= names:
        sys.exit("Incomplete base game")
    if len(names) > 512:
        sys.exit("Too many archives")
    manifest = []
    with zipfile.ZipFile(target, "a", compression=zipfile.ZIP_DEFLATED,
                         compresslevel=1, allowZip64=False) as apk:
        for path in paths:
            name = path.name.lower()
            digest = hashlib.sha256()
            entry = "assets/bundle/" + name
            # Movie archives are already compressed. Stream every input once.
            if name.startswith(("movies", "movmd")):
                entry = zipfile.ZipInfo(entry)
            count = 0
            with path.open("rb") as src, apk.open(entry, "w") as dest:
                for chunk in iter(lambda: src.read(1024 * 1024), b""):
                    count += len(chunk)
                    digest.update(chunk)
                    dest.write(chunk)
            if count != path.stat().st_size or count > 1 << 30:
                sys.exit(f"Archive changed while packaging: {name}")
            manifest.append(f"{name} {count} {digest.hexdigest()}\n")
        apk.writestr("assets/bundle/index", "".join(manifest).encode("ascii"))


if __name__ == "__main__":
    command, src, dst = sys.argv[1:]
    {"prepare": prepare, "append": append}[command](Path(src), Path(dst))
