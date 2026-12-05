# Quantloadly implementation status

**Version:** `0.1.0`

**Last verified:** 2026-12-05 on Apple Silicon, macOS 27.2.1, Rust 1.100.1, Swift 6.4.2, Xcode 27.2, SwiftLint 0.65.1 and XcodeGen 2.49.0.

**Release state:** GitHub source release is the distribution target. Local ad-hoc Debug and Release builds pass. See the manual verification matrix for runtime scenarios and clean-Mac testing.

## v0.1.0 scope

**Target:** the first public release is a developer preview for Apple Silicon Macs, distributed through GitHub as source code only. No prebuilt installer is included; Apple signing and notarization are not release requirements.

New features outside this list are deferred until after v0.1.0. The release window is limited to fixes, documentation, and verification.

**In scope**

- Building from source with `just ci` and `./scripts/release.sh --local`.
- Apple ID sign-in for free and paid accounts, including trusted-device and SMS 2FA, plus P12 and `.mobileprovision` signing.
- IPA inspection and patching, inside-out signing, nested `.appex`/framework handling, and USB or Wi-Fi installation.
- Background Auto-Refresh with the GUI closed and across a Mac restart, preserving installed app data.
- Local Mac installation on Apple Silicon and pairing-file export.
- English UI.

**Out of scope for v0.1.0**

- Sparkle updates, a signed appcast, and in-app update checks.
- Full Russian localization; the shipped UI is English until the localization build phase and string migration land.
- Custom-entitlements UI, syslog UI, and the `quantloadly://` URL scheme.
- Apple TV and visionOS targets, Intel Macs, built-in Anisette, and any App Store DRM circumvention.

**Runtime verification**

- The automated suite covers local builds, synthetic signing fixtures, and IPC. The manual matrix covers live devices, Apple services, and Auto-Refresh after a restart.

| Area | Implemented | Pending verification or work |
|---|---|---|
| Backend and GUI | arm64 daemon and SwiftUI build, stdio fallback, Unix socket, stable `run/d.sock` alias for launchd sockets, protocol handshake, bounded jobs and output | Helper lifecycle and USB activation on a signed installation, full GUI energy profile |
| Devices | USB and Wi-Fi discovery and install paths, one-second device-enumeration cache, Local Mac wrapper, pairing and backend syslog endpoints | Fresh physical-device tests, SIP-enabled wrapper launch, syslog UI |
| Apple ID | Remote Anisette consent, SRP, trusted-device and SMS challenge handling, team and development certificate paths | Live push/SMS, System/Built-in Anisette, signed profile distribution |
| IPA | Archive checks, atomic export publication, post-install record publication, patch recipes, inside-out signing, P12 and ad-hoc export, CMS signature and Apple-chain verification, profile expiry/certificate/device eligibility | Real Apple profile vectors, full entitlement and ID migration coverage |
| Refresh | Helper scheduling with five-minute normal checks, 30-second test checks and no polling when disabled; helper registered as a login item with both SMAppService and `~/Library/LaunchAgents` fallbacks; cross-process refresh lock, retry backoff, reauthentication status | Auto-Refresh after reboot on a signed installation, background notification delivery, Wi-Fi re-sign with app data preserved |
| Packaging | GitHub source archives from the release tag. Local arm64 app, ad-hoc DMG and PKG build path | Sparkle is out of scope for v0.1.0 |
| App integration | English UI, app icon, app and device views, settings; unfinished URL install entry point removed | v0.1.0 UI polish; Russian localization, custom-entitlements UI and syslog UI are post-v0.1.0 |

See [manual verification](manual-tests.md) for the device, Apple-service, and signing scenarios.

## Verification snapshot

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | PASS |
| `cargo test --locked --workspace` | PASS — 121 passed, 0 failed, 0 ignored |
| `just test-swift` | PASS — 10 passed |
| `swiftlint lint --config .swiftlint.yml` | PASS — 9 warnings, 0 serious |
| `cargo deny --locked check` | PASS — advisories, bans, licenses and sources OK |
| `just build-app` | PASS — arm64 Debug app, nested signatures valid |
| `./scripts/release.sh --local` | PASS — Release app, DMG and PKG, nested signatures valid |
| `hdiutil verify` DMG | PASS — checksum valid |
| `pkgutil --payload-files` PKG | PASS — GUI, daemon and helper payloads present |
| `./scripts/check-hygiene.sh` | PASS inside a Git work tree; exits 1 outside one |
| `git diff --check` | PASS |

Generated build products are not source: `target/`, `build/`, `macos/Quantloadly/.build/`, `macos/Quantloadly/Quantloadly.xcodeproj/` and `macos/Quantloadly/build/` are ignored and can be recreated with `just ci` or `./scripts/release.sh --local`. `just ci` now builds both the Debug app and the Release app/DMG/PKG.

## Release checks

| Area | Check |
|---|---|
| Source release | Confirm tag/version, release notes, license files, and repository history contain no credentials or private user/device data |
| Device E2E | USB install, Wi-Fi refresh with GUI closed, cancellation/retry, app-data preservation, expired sign-in |
| Apple services | Live Apple ID, trusted-device push, SMS, consent, reauthentication and Anisette provider selection |
| Signing features | Real Apple-generated profiles and P12 material, nested extensions, entitlement/ID migration |
| Lifecycle | Auto-Refresh after reboot, USB wake, idle exit, background notification delivery |
| Optional ad-hoc artifacts | Clearly label as experimental; state that they are not notarized or Gatekeeper-validated and may be blocked by macOS |
| Product | English UI, app icon, no inert settings; Russian localization, custom-entitlements UI, syslog UI and URL installation are post-v0.1.0 |
| Update channel (post-v0.1.0) | Trusted project key, signed appcast, persisted profile version, runtime profile application |
