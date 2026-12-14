#!/usr/bin/env python3
"""dist/MrTrial.app を組み立てる（手元用の署名だけ。配るための署名と公証は、別）。
使い方: python3 scripts/make_app.py"""
import json
import pathlib
import plistlib
import shutil
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
APP = ROOT / "dist" / "MrTrial.app"
BUNDLE_ID = "com.hitoshi.mrtrial"


def run(*args, cwd=ROOT, capture=False):
    return subprocess.run([str(a) for a in args], cwd=cwd, check=True, text=True,
                          capture_output=capture).stdout


def third_party_licenses():
    """core に入る Rust の依存（通常の依存だけ）のライセンス本文を、まとめる"""
    meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked",
                          "--filter-platform", "aarch64-apple-darwin", capture=True))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, todo = set(), list(meta["workspace_members"])
    while todo:
        pid = todo.pop()
        if pid in seen:
            continue
        seen.add(pid)
        todo += [d["pkg"] for d in nodes[pid]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    out = ["MrTrial includes the following third-party software.",
           "SQLite (bundled through libsqlite3-sys) is in the public domain.", ""]
    missing = []
    for p in sorted((packages[i] for i in seen if i not in meta["workspace_members"]), key=lambda p: p["name"]):
        out += ["=" * 70, f'{p["name"]} {p["version"]} — {p["license"] or "see license file"}', p["repository"] or ""]
        folder = pathlib.Path(p["manifest_path"]).parent
        texts = sorted(f for f in folder.iterdir()
                       if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
        if not texts:
            missing.append(f'{p["name"]} {p["version"]}')
        for f in texts:
            out += ["", f"--- {f.name} ---", f.read_text(errors="replace").strip()]
        out.append("")
    return "\n".join(out) + "\n", missing


def main():
    version = json.loads(run("cargo", "metadata", "--format-version", "1", "--no-deps", "--locked",
                             capture=True))["packages"][0]["version"]
    run("cargo", "build", "--release", "--locked")
    run("swift", "build", "-c", "release", cwd=ROOT / "app")

    shutil.rmtree(APP, ignore_errors=True)
    contents = APP / "Contents"
    for d in ("MacOS", "Helpers", "Resources"):
        (contents / d).mkdir(parents=True)
    shutil.copy2(ROOT / "app/.build/release/MrTrial", contents / "MacOS/MrTrial")
    # MacOS/ に mrtrial を置くと、大文字と小文字を区別しないディスクで本体とぶつかるので、Helpers/
    shutil.copy2(ROOT / "target/release/mrtrial", contents / "Helpers/mrtrial")
    shutil.copy2(ROOT / "LICENSE", contents / "Resources/LICENSE")
    text, missing = third_party_licenses()
    (contents / "Resources/THIRD-PARTY-LICENSES.txt").write_text(text)

    with tempfile.TemporaryDirectory() as tmp:
        iconset = pathlib.Path(tmp) / "AppIcon.iconset"
        run("swift", ROOT / "scripts/make_icon.swift", iconset)
        run("iconutil", "-c", "icns", iconset, "-o", contents / "Resources/AppIcon.icns")

    with open(contents / "Info.plist", "wb") as f:
        plistlib.dump({
            "CFBundleIdentifier": BUNDLE_ID,
            "CFBundleName": "MrTrial",
            "CFBundleExecutable": "MrTrial",
            "CFBundleIconFile": "AppIcon",
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": version,
            "CFBundleVersion": version,
            "CFBundleDevelopmentRegion": "en",
            "CFBundleLocalizations": ["en", "ja"],
            "LSMinimumSystemVersion": "13.0",
            "NSHighResolutionCapable": True,
            "NSHumanReadableCopyright": "Copyright (c) 2026 TABATA Hitoshi. MIT License.",
        }, f)

    run("codesign", "--force", "--sign", "-", contents / "Helpers/mrtrial")
    run("codesign", "--force", "--sign", "-", APP)
    run("codesign", "--verify", "--deep", "--strict", APP)
    print(f"{APP} (version {version})")
    if missing:
        print("ライセンス本文が同梱されていない依存:", ", ".join(missing))


if __name__ == "__main__":
    main()
