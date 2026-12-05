# Quantloadly implementation status

**Release `v0.1.4`** is a developer preview for Apple Silicon. The GitHub release described in README includes source archives and ad-hoc arm64 DMG and PKG installers. The installers are not notarized.

The UI polish, icon refresh, and layout fixes are documented in the [v0.1.4 release notes](release-notes/v0.1.4.md) and [v0.1.3 release notes](release-notes/v0.1.3.md), and earlier reliability fixes are in the [v0.1.2 release notes](release-notes/v0.1.2.md) and [audit follow-up](audit-remediation-ru.md). The [manual verification matrix](manual-tests.md) tracks the device and clean-Mac scenarios still to verify.

**Local verification** runs on Apple Silicon, macOS 27.2.1 with SIP disabled, Rust 1.100.1, Xcode 27.2.

## Developer preview scope

**In scope**

- Building from source with `just ci` and `./scripts/release.sh --local`.
- Apple ID sign-in for free and paid accounts, including trusted-device and SMS 2FA, plus P12 and `.mobileprovision` signing.
- IPA inspection and patching, inside-out signing, nested `.appex`/framework handling, and USB or Wi-Fi installation.
- Background Auto-Refresh with the GUI closed and across a Mac restart, preserving installed app data.
- Local Mac installation on Apple Silicon and pairing-file export.
- English UI.

**Out of scope for the developer preview**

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
| Apple ID | Current opt-in for Remote Anisette, SRP, trusted-device and SMS challenge handling, Apple team selection and development certificate paths | Live push/SMS, System/Built-in Anisette, signed profile distribution |
| IPA | Archive checks, atomic export publication, post-install record publication, patch recipes, inside-out signing, P12 and ad-hoc export, CMS signature and Apple-chain verification, profile expiry/certificate/device eligibility | Real Apple profile vectors, full entitlement and ID migration coverage |
| Refresh | Helper scheduling with five-minute normal checks, 30-second test checks and no polling when disabled. Saves the install identity and input files, coordinates per-device installs and checks record revisions. Tracks retries and reauthentication | Auto-Refresh after reboot on a signed installation, background notification delivery, Wi-Fi re-sign with app data preserved |
| Packaging | Source archives from the release tag, arm64 preview DMG/PKG, local bundle and payload smoke tests | Clean-Mac Gatekeeper verification and Sparkle |
| App integration | English UI, app icon, app and device views, settings; unfinished URL install entry point removed | Russian localization, custom-entitlements UI, syslog UI and the URL scheme |

See [manual verification](manual-tests.md) for the device, Apple-service, and signing scenarios.

## Verification commands

| Check | Coverage |
|---|---|
| `just test-rust` and `just test-swift` | Rust core and storage, synthetic signing, IPC and Swift client including recovery through a new connection |
| `just fmt-check`, `just clippy`, `just lint-swift` and `just deny` | Format, lint, dependency and license checks. Approved exceptions remain in `deny.toml`. |
| `just build-app` | arm64 Debug app and nested-signature verification |
| `just test-bundle` | Release app, DMG, PKG, packaged binaries, settings persistence, headless view-model checks and release-version alignment |
| `just ci` | Full local automated suite and repository hygiene |
| [Manual matrix](manual-tests.md) | Physical devices, Apple services, Local Mac, clean installation and Auto-Refresh after restart |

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
| Product | English UI, app icon, settings; Russian localization, custom-entitlements UI, syslog UI and URL installation are outside this preview |
| Update channel | Trusted project key, signed appcast, persisted profile version, runtime profile application |
