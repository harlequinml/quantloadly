#!/usr/bin/env bash
set -euo pipefail

export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

if [ "$#" -gt 1 ] || { [ "$#" -eq 1 ] && [ "$1" != "--local" ]; }; then
  echo "Usage: $0 [--local]" >&2
  exit 2
fi
version="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c '
import json, sys
print(next(package["version"] for package in json.load(sys.stdin)["packages"] if package["name"] == "quantloadlyd"))
')"
build_number="${QL_BUILD_NUMBER:-1}"
if [[ ! "$build_number" =~ ^[1-9][0-9]*$ ]]; then
  echo "QL_BUILD_NUMBER must be a positive integer." >&2
  exit 2
fi

echo "=== Quantloadly arm64 Release Build ==="
# Panic locations and tracing metadata can include source paths from dependencies.
rust_flags="$(python3 - "$REPO_ROOT" <<'PY'
import os
import sys

separator = "\x1f"
flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
if flags is None:
    flags = separator.join(os.environ.get("RUSTFLAGS", os.environ.get("CARGO_BUILD_RUSTFLAGS", "")).split())
home = os.environ["HOME"]
cargo_home = os.environ.get("CARGO_HOME") or os.path.join(home, ".cargo")
remaps = ((home, "/build-home"), (cargo_home, "/cargo"), (sys.argv[1], "/source/quantloadly"))
sys.stdout.write(separator.join(filter(None, [flags, *(f"--remap-path-prefix={path}={mapped}" for path, mapped in remaps)])))
PY
)"
CARGO_ENCODED_RUSTFLAGS="$rust_flags" cargo build --locked --release -p quantloadlyd --target aarch64-apple-darwin
[[ "$(lipo -archs target/aarch64-apple-darwin/release/quantloadlyd)" == arm64 ]]

mkdir -p "$REPO_ROOT/build" target/release
rm -f "$REPO_ROOT/build/SHA256SUMS"
cp target/aarch64-apple-darwin/release/quantloadlyd target/release/quantloadlyd

cd "$REPO_ROOT/macos/Quantloadly"
xcodegen generate --spec project.yml
xcodebuild -project Quantloadly.xcodeproj \
  -scheme Quantloadly \
  -configuration Release \
  -arch arm64 \
  -derivedDataPath build \
  CODE_SIGNING_ALLOWED=NO \
  MARKETING_VERSION="$version" CURRENT_PROJECT_VERSION="$build_number" \
  build

APP_PATH="$PWD/build/Build/Products/Release/Quantloadly.app"
DAEMON_APP="$APP_PATH/Contents/Helpers/QuantloadlyDaemon.app"
[[ "$(lipo -archs "$APP_PATH/Contents/MacOS/Quantloadly")" == arm64 ]]
[[ "$(lipo -archs "$APP_PATH/Contents/MacOS/quantloadlyd")" == arm64 ]]
[[ "$(lipo -archs "$DAEMON_APP/Contents/MacOS/QuantloadlyDaemon")" == arm64 ]]

python3 "$REPO_ROOT/scripts/third-party-notices.py" > "$APP_PATH/Contents/Resources/ThirdPartyNotices.txt"
echo "=== Bundle assertions ==="
LA_DIR="$APP_PATH/Contents/Library/LaunchAgents"
for plist in "$LA_DIR/com.quantloadly.app.agent.plist" "$LA_DIR/com.quantloadly.app.helper.plist"; do
  [ -f "$plist" ] || { echo "ERROR: missing bundle LaunchAgent plist: $plist" >&2; exit 1; }
  plutil -lint "$plist"
done
icon_file="$APP_PATH/Contents/Resources/AppIcon.icns"
if [ ! -f "$icon_file" ] && [ ! -f "$APP_PATH/Contents/Resources/Assets.car" ]; then
  echo "ERROR: missing bundle icon: expected AppIcon.icns or Assets.car in Contents/Resources" >&2
  exit 1
fi
if [ -f "$icon_file" ]; then
  echo "OK: bundle icon: AppIcon.icns"
else
  echo "OK: bundle icon: Assets.car"
fi

info_plist="$APP_PATH/Contents/Info.plist"
info_version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$info_plist")"
info_build="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$info_plist")"
if [ "$info_version" != "$version" ]; then
  echo "ERROR: CFBundleShortVersionString '$info_version' != expected version '$version'" >&2
  exit 1
fi
if [ "$info_build" != "$build_number" ]; then
  echo "ERROR: CFBundleVersion '$info_build' != expected build number '$build_number'" >&2
  exit 1
fi
echo "OK: bundle contents and Info.plist versions ($version / $build_number)"

xcrun strip -S "$APP_PATH/Contents/MacOS/Quantloadly" "$DAEMON_APP/Contents/MacOS/QuantloadlyDaemon"
python3 - "$APP_PATH" "$REPO_ROOT" <<'PY'
import os
from pathlib import Path
import sys

app = Path(sys.argv[1])
private_paths = [os.fsencode(os.environ["HOME"]), os.fsencode(sys.argv[2])]
for member in app.rglob("*"):
    if member.is_file():
        data = member.read_bytes()
        if any(path in data for path in private_paths):
            raise SystemExit(f"Build machine path in bundle member: {member.relative_to(app)}")
PY
echo "OK: no build machine home or repository paths in bundled files"

app_sign=(--force --options runtime --timestamp=none --sign -)
pkg_args=(--identifier com.quantloadly.app --version "$version" --install-location /Applications)
for code in "$APP_PATH/Contents/MacOS/quantloadlyd" "$DAEMON_APP" "$APP_PATH"; do
  codesign "${app_sign[@]}" "$code"
  codesign --verify --strict "$code"
done
codesign --verify --deep --strict "$APP_PATH"

stage="$(mktemp -d "$REPO_ROOT/build/packaging.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
DMG_STAGE="$stage/dmg"
DMG_OUT="$REPO_ROOT/build/Quantloadly-arm64.dmg"
mkdir "$DMG_STAGE"
cp -R "$APP_PATH" "$DMG_STAGE/Quantloadly.app"
ln -s /Applications "$DMG_STAGE/Applications"

hdiutil create -volname "Quantloadly" -srcfolder "$DMG_STAGE" -ov -format UDZO "$DMG_OUT"
hdiutil verify "$DMG_OUT"

PKG_STAGE="$stage/pkg"
PKG_PLIST="$stage/pkg-components.plist"
PKG_OUT="$REPO_ROOT/build/Quantloadly-arm64.pkg"
mkdir "$PKG_STAGE"
cp -R "$APP_PATH" "$PKG_STAGE/Quantloadly.app"
pkgbuild --analyze --root "$PKG_STAGE" "$PKG_PLIST"
python3 - "$PKG_PLIST" <<'PY'
import plistlib, sys
path = sys.argv[1]
with open(path, "rb") as f:
    items = plistlib.load(f)
for item in items:
    item["BundleIsRelocatable"] = False
with open(path, "wb") as f:
    plistlib.dump(items, f)
PY
pkgbuild \
  --root "$PKG_STAGE" \
  --component-plist "$PKG_PLIST" \
  "${pkg_args[@]}" \
  "$PKG_OUT"
python3 - "$PKG_OUT" <<'PY'
import hashlib, os, pwd, struct, sys, tempfile, zlib
import xml.etree.ElementTree as ET
from pathlib import Path

pkg = Path(sys.argv[1])
raw = pkg.read_bytes()
magic, hdr_size, version, toc_comp_len, toc_uncomp_len, cksum_alg = struct.unpack(">4sHHQQI", raw[:28])
assert magic == b"xar!", f"Unexpected magic: {magic!r}"
assert hdr_size == 28, f"Unexpected header size: {hdr_size}"
assert cksum_alg in (1, 2, 3), f"Unexpected checksum algorithm: {cksum_alg}"

toc_comp = raw[hdr_size:hdr_size + toc_comp_len]
heap = bytearray(raw[hdr_size + toc_comp_len:])
toc_xml = zlib.decompress(toc_comp)
assert len(toc_xml) == toc_uncomp_len, "Uncompressed TOC length mismatch"

root = ET.fromstring(toc_xml)
toc = root.find("toc")
assert toc is not None, "Missing <toc> element"
assert toc.find("signature") is None, "Unexpected signature element in XAR TOC"

cksum_el = toc.find("checksum")
assert cksum_el is not None, "Missing <checksum> element"
ck_offset = int(cksum_el.findtext("offset"))
ck_size = int(cksum_el.findtext("size"))
ck_style = cksum_el.attrib.get("style", "").lower()
hasher = {"sha1": hashlib.sha1, "sha256": hashlib.sha256, "sha512": hashlib.sha512}[ck_style]
old_digest = hasher(toc_comp).digest()
assert bytes(heap[ck_offset:ck_offset + ck_size]) == old_digest, "Existing TOC checksum mismatch"

for file_el in toc.findall(".//file"):
    for tag, value in (("uid", "0"), ("user", "root"), ("gid", "0"), ("group", "wheel")):
        el = file_el.find(tag)
        if el is not None:
            el.text = value
    for strip_tag in ("inode", "deviceno"):
        el = file_el.find(strip_tag)
        if el is not None:
            file_el.remove(el)

new_toc_xml = b'<?xml version="1.0" encoding="UTF-8"?>\n' + ET.tostring(root, encoding="utf-8") + b"\n"
toc_text = new_toc_xml.decode("utf-8")
login_name = pwd.getpwuid(os.getuid()).pw_name
assert os.environ["HOME"] not in toc_text, "HOME path leaked into PKG XAR TOC"
if login_name and login_name != "root":
    assert login_name not in toc_text, "Build user name leaked into PKG XAR TOC"

new_toc_comp = zlib.compress(new_toc_xml, level=9)
new_digest = hasher(new_toc_comp).digest()
assert len(new_digest) == ck_size, "Updated TOC checksum length mismatch"
heap[ck_offset:ck_offset + ck_size] = new_digest

new_hdr = struct.pack(">4sHHQQI", magic, hdr_size, version, len(new_toc_comp), len(new_toc_xml), cksum_alg)
fd, tmp_name = tempfile.mkstemp(prefix=".pkg-norm-", dir=pkg.parent)
try:
    with os.fdopen(fd, "wb") as stream:
        stream.write(new_hdr)
        stream.write(new_toc_comp)
        stream.write(heap)
    os.chmod(tmp_name, 0o644)
    os.replace(tmp_name, pkg)
except Exception:
    if os.path.exists(tmp_name):
        os.unlink(tmp_name)
    raise
PY
echo "OK: PKG XAR TOC normalized to root/wheel"
payload="$(pkgutil --payload-files "$PKG_OUT")"
grep -qF "Quantloadly.app/Contents/MacOS/Quantloadly" <<< "$payload"
grep -qF "Quantloadly.app/Contents/Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon" <<< "$payload"
for payload_path in \
  "Quantloadly.app/Contents/Library/LaunchAgents/com.quantloadly.app.agent.plist" \
  "Quantloadly.app/Contents/Library/LaunchAgents/com.quantloadly.app.helper.plist"; do
  grep -qF "$payload_path" <<< "$payload" || {
    echo "ERROR: PKG payload missing: $payload_path" >&2
    exit 1
  }
done
if ! grep -qF "Quantloadly.app/Contents/Resources/AppIcon.icns" <<< "$payload" \
  && ! grep -qF "Quantloadly.app/Contents/Resources/Assets.car" <<< "$payload"; then
  echo "ERROR: PKG payload missing an app icon (AppIcon.icns or Assets.car)" >&2
  exit 1
fi
echo "OK: PKG payload contents verified"

(cd "$REPO_ROOT/build" && shasum -a 256 Quantloadly-arm64.dmg Quantloadly-arm64.pkg > SHA256SUMS)
(cd "$REPO_ROOT/build" && shasum -a 256 -c SHA256SUMS)

echo "=== Release Build Complete ==="
echo "App: $APP_PATH"
echo "DMG: $DMG_OUT"
echo "PKG: $PKG_OUT"
