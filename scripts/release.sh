#!/usr/bin/env bash
set -euo pipefail

export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

mode="${1:---local}"
case "$mode" in
  --local) ;;
  --distribution)
    : "${DEVELOPER_ID_APP:?Developer ID Application identity required}"
    : "${DEVELOPER_ID_INSTALLER:?Developer ID Installer identity required}"
    : "${NOTARY_PROFILE:?notarytool Keychain profile required}"
    : "${QL_BUILD_NUMBER:?numeric release build number required}"
    if [ -n "${NOTARY_KEYCHAIN:-}" ]; then
      [ -f "$NOTARY_KEYCHAIN" ] || { echo "NOTARY_KEYCHAIN does not exist: $NOTARY_KEYCHAIN" >&2; exit 2; }
    fi
    ;;
  *) echo "Usage: $0 [--local|--distribution]" >&2; exit 2 ;;
esac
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
# Distribution-only artifacts from a previous run are not valid for local output.
rm -f "$REPO_ROOT/build/SHA256SUMS" "$REPO_ROOT/build/quantloadly.rb"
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
if [ "$mode" = "--distribution" ]; then
  app_sign=(--force --options runtime --timestamp --sign "$DEVELOPER_ID_APP")
  pkg_args+=(--sign "$DEVELOPER_ID_INSTALLER")
fi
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

if [ "$mode" = "--distribution" ]; then
  codesign --force --timestamp --sign "$DEVELOPER_ID_APP" "$DMG_OUT"
  codesign --verify --strict "$DMG_OUT"
  pkgutil --check-signature "$PKG_OUT"
  # These requests are available only through the explicit distribution mode.
  notary_args=(--keychain-profile "$NOTARY_PROFILE")
  if [ -n "${NOTARY_KEYCHAIN:-}" ]; then
    notary_args+=(--keychain "$NOTARY_KEYCHAIN")
  fi
  for artifact in "$DMG_OUT" "$PKG_OUT"; do
    notary_json="$(mktemp "${TMPDIR:-/tmp}/notary.XXXXXX.json")"
    xcrun notarytool submit "$artifact" --output-format json "${notary_args[@]}" --wait > "$notary_json"
    notary_status="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["status"])' "$notary_json")"
    rm -f "$notary_json"
    if [ "$notary_status" != "Accepted" ]; then
      echo "ERROR: notarization of $(basename "$artifact") returned status '$notary_status' (expected 'Accepted')" >&2
      exit 1
    fi
    echo "OK: notarization Accepted: $(basename "$artifact")"
    xcrun stapler staple "$artifact"
    xcrun stapler validate "$artifact"
  done
  spctl --assess --type open --context context:primary-signature "$DMG_OUT"
  spctl --assess --type install "$PKG_OUT"
  (cd "$REPO_ROOT/build" && shasum -a 256 Quantloadly-arm64.dmg Quantloadly-arm64.pkg > SHA256SUMS)
  (cd "$REPO_ROOT/build" && shasum -a 256 -c SHA256SUMS)
  digest="$(shasum -a 256 "$DMG_OUT" | awk '{print $1}')"
  sed -e "s/@VERSION@/$version/g" -e "s/@SHA256@/$digest/g" \
    "$REPO_ROOT/packaging/homebrew/quantloadly.rb.in" > "$REPO_ROOT/build/quantloadly.rb"
fi

echo "=== Release Build Complete ==="
echo "App: $APP_PATH"
echo "DMG: $DMG_OUT"
echo "PKG: $PKG_OUT"
