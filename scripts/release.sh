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
cargo build --locked --release -p quantloadlyd --target aarch64-apple-darwin
lipo -archs target/aarch64-apple-darwin/release/quantloadlyd | grep -qx "arm64"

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
lipo -archs "$APP_PATH/Contents/MacOS/Quantloadly" | grep -qx "arm64"
lipo -archs "$APP_PATH/Contents/MacOS/quantloadlyd" | grep -qx "arm64"
lipo -archs "$DAEMON_APP/Contents/MacOS/QuantloadlyDaemon" | grep -qx "arm64"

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
pkgutil --payload-files "$PKG_OUT" | grep -q "Quantloadly.app/Contents/MacOS/Quantloadly"
pkgutil --payload-files "$PKG_OUT" | grep -q "Quantloadly.app/Contents/Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon"
for payload_path in \
  "Quantloadly.app/Contents/Library/LaunchAgents/com.quantloadly.app.agent.plist" \
  "Quantloadly.app/Contents/Library/LaunchAgents/com.quantloadly.app.helper.plist"; do
  pkgutil --payload-files "$PKG_OUT" | grep -qF "$payload_path" || {
    echo "ERROR: PKG payload missing: $payload_path" >&2
    exit 1
  }
done
if ! pkgutil --payload-files "$PKG_OUT" | grep -qF "Quantloadly.app/Contents/Resources/AppIcon.icns" \
  && ! pkgutil --payload-files "$PKG_OUT" | grep -qF "Quantloadly.app/Contents/Resources/Assets.car"; then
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
