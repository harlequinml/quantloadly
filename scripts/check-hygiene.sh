#!/usr/bin/env bash
set -euo pipefail

echo "=== Quantloadly Hygiene Check ==="

# 1. Verify arm64-only binaries if built
check_arm64() {
    local bin="$1"
    if [ -f "$bin" ]; then
        local archs
        archs="$(lipo -archs "$bin")"
        if [ "$archs" != "arm64" ]; then
            echo "ERROR: $bin has architectures '$archs' (expected 'arm64' only)"
            exit 1
        fi
        echo "OK arm64-only: $bin"
    fi
}

check_arm64 "target/debug/quantloadlyd"
check_arm64 "target/release/quantloadlyd"
check_arm64 "macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/MacOS/Quantloadly"
check_arm64 "macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/MacOS/quantloadlyd"
check_arm64 "macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon"

# 1b. Verify Release app bundle (when release.sh --local has run)
RELEASE_APP="macos/Quantloadly/build/Build/Products/Release/Quantloadly.app"
check_arm64 "target/aarch64-apple-darwin/release/quantloadlyd"
check_arm64 "$RELEASE_APP/Contents/MacOS/Quantloadly"
check_arm64 "$RELEASE_APP/Contents/MacOS/quantloadlyd"
check_arm64 "$RELEASE_APP/Contents/Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon"

if [ -d "$RELEASE_APP" ]; then
    LA_DIR="$RELEASE_APP/Contents/Library/LaunchAgents"
    for plist in "$LA_DIR/com.quantloadly.app.agent.plist" "$LA_DIR/com.quantloadly.app.helper.plist"; do
        if [ ! -f "$plist" ]; then
            echo "ERROR: Release app missing LaunchAgent plist: $plist"
            exit 1
        fi
        plutil -lint "$plist" >/dev/null || { echo "ERROR: plutil -lint failed for $plist"; exit 1; }
        echo "OK plist: $plist"
    done
    icon_icns="$RELEASE_APP/Contents/Resources/AppIcon.icns"
    icon_car="$RELEASE_APP/Contents/Resources/Assets.car"
    if [ ! -f "$icon_icns" ] && [ ! -f "$icon_car" ]; then
        echo "ERROR: Release app missing an app icon (AppIcon.icns or Assets.car)"
        exit 1
    fi
    if [ -f "$icon_icns" ]; then echo "OK icon: AppIcon.icns"; else echo "OK icon: Assets.car"; fi
fi

# 2. Verify no forbidden files exist in tracked git tree
FORBIDDEN_REGEX='(libCoreADI\.so|libstoreservicescore\.so|corecrypto|CydiaSubstrate|\.ipa$|\.p12$|\.mobileprovision$|\.cer$|\.crt$|\.key$|\.pem$|\.dmg$|\.pkg$|state\.db$|state\.db-wal$|state\.db-shm$)'
if ! tracked_files="$(git ls-files)"; then
    echo "ERROR: cannot enumerate tracked files; a Git work tree is required"
    exit 1
fi
if printf '%s\n' "$tracked_files" | grep -E "$FORBIDDEN_REGEX"; then
    echo "ERROR: Forbidden file detected in git tree!"
    exit 1
fi
echo "OK: no forbidden binaries or signing artifacts in git tree"

python3 tests/audit/check_catalog.py
python3 tests/audit/check_swift_strings.py
python3 tests/audit/check_error_codes.py
python3 tests/audit/check_license_versions.py
echo "=== Hygiene Check PASSED ==="
