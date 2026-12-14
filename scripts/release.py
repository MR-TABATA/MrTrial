#!/usr/bin/env python3
"""配布用の DMG を作る: 組み立て → Developer ID で署名 → 公証 → ステープル → 確認。
公開（GitHub のリリース）は、ここではしない。

使い方:
  SIGN_IDENTITY=<Developer ID の名前か SHA-1> NOTARY_PROFILE=<notarytool の登録名> python3 scripts/release.py
"""
import hashlib
import os
import pathlib
import plistlib
import shutil
import subprocess
import sys
import tempfile

import make_app
from make_app import APP, ROOT, run

DIST = ROOT / "dist"


def notarize(path, profile):
    """提出して結果を待つ。受理されなければ、Apple の記録を出して止める"""
    out = run("xcrun", "notarytool", "submit", path, "--keychain-profile", profile,
              "--wait", "--output-format", "plist", capture=True)
    result = plistlib.loads(out.encode())
    print(f"公証 {path.name}: {result.get('status')} (id {result.get('id')})", flush=True)
    if result.get("status") != "Accepted":
        subprocess.run(["xcrun", "notarytool", "log", result["id"], "--keychain-profile", profile])
        sys.exit("公証が通りませんでした")


def main():
    identity = os.environ.get("SIGN_IDENTITY")
    profile = os.environ.get("NOTARY_PROFILE")
    if not identity or not profile:
        sys.exit(__doc__)

    make_app.main()
    version = plistlib.loads((APP / "Contents/Info.plist").read_bytes())["CFBundleShortVersionString"]

    sign = ["codesign", "--force", "--sign", identity, "--timestamp", "--options", "runtime"]
    run(*sign, "--identifier", f"{make_app.BUNDLE_ID}.core", APP / "Contents/Helpers/mrtrial")
    run(*sign, APP)
    run("codesign", "--verify", "--deep", "--strict", APP)

    dmg = DIST / f"MrTrial-{version}-arm64.dmg"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        zipped = tmp / "MrTrial.zip"
        run("ditto", "-c", "-k", "--keepParent", APP, zipped)
        notarize(zipped, profile)
        run("xcrun", "stapler", "staple", APP)

        stage = tmp / "stage"
        stage.mkdir()
        run("ditto", APP, stage / "MrTrial.app")
        (stage / "Applications").symlink_to("/Applications")
        dmg.unlink(missing_ok=True)
        run("hdiutil", "create", "-volname", "MrTrial", "-srcfolder", stage, "-format", "UDZO", dmg)

    run("codesign", "--sign", identity, "--timestamp", dmg)
    notarize(dmg, profile)
    run("xcrun", "stapler", "staple", dmg)

    run("xcrun", "stapler", "validate", APP)
    run("xcrun", "stapler", "validate", dmg)
    run("spctl", "--assess", "--type", "execute", "--verbose=2", APP)
    run("spctl", "--assess", "--type", "open", "--context", "context:primary-signature", "--verbose=2", dmg)
    print(f"{dmg}\nsha256 {hashlib.sha256(dmg.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    main()
