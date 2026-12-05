# Quantloadly implementation status

[Project overview](../README.md) · [Changelog](../CHANGELOG.md) · [Manual verification matrix](manual-tests.md)

[**v0.1.4**](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4) is the published Apple Silicon developer preview. It includes tagged source archives and arm64 DMG and PKG assets. The app is ad-hoc signed and the installers lack notarization. See the [release notes](release-notes/v0.1.4.md) for the changes in that tag.

The main branch adds automated coverage for Remote Anisette consent, SMS 2FA retry and expiry recovery, disabled Auto-Refresh, socket and bundle behavior, and LaunchAgent wiring. The automated checks use synthetic inputs and local fixtures.

## Compatibility and verification

The app targets Apple Silicon and macOS 14 or later. The documented local build and packaging environment is macOS 27.2.1 on arm64 with SIP disabled, Xcode 27.2, and Rust 1.100.1. GitHub Actions runs the automated pipeline on the `macos-15` runner. A clean system with SIP and Gatekeeper enabled remains a separate verification scenario.

| Area | Implemented | Pending manual verification |
| --- | --- | --- |
| Daemon and GUI | SwiftUI app and local Rust daemon, protocol handshake, launchd socket activation, stdio fallback, bounded jobs, and reconnect recovery | Background lifecycle and USB wake on a signed installation |
| Devices | USB and Wi-Fi discovery and install, Local Mac wrapper, pairing export and backend injection, and backend syslog | Physical USB/Wi-Fi installs, pairing scenarios, and a SIP-enabled Local Mac launch |
| Apple ID | Free and paid account path, explicit Remote Anisette consent, trusted-device and SMS challenges, team selection, and development certificate import or creation | Live Apple accounts, trusted-device push, SMS, and reauthentication |
| IPA | Archive checks, metadata patches, signed and unsigned export, inside-out signing, and CMS, certificate, entitlement, and device checks for imported profiles | Real Apple-issued profiles and P12 material with nested extensions, including entitlement and App ID migration |
| Auto-Refresh | Scheduling helper, saved install inputs and identity, per-device locking, record revision checks, retries, and no polling while globally disabled | Auto-Refresh after reboot, notifications, and Wi-Fi refresh with app data preserved |
| Packaging | arm64 Debug/Release builds, app icon, and DMG/PKG smoke checks | Clean-Mac Gatekeeper checks and runtime coverage across the supported OS range |

The macOS UI is English. Localized README files cover the repository overview. Sparkle, app UI localization, custom-entitlements and syslog UI, the `quantloadly://` URL scheme, Intel Macs, Apple TV, visionOS, built-in Anisette, and App Store DRM removal are outside the preview. Runtime Apple protocol updates remain pending. See the [protocol profile reference](protocol-profile.md).

## Automated checks

| Command | Coverage |
| --- | --- |
| `just test-rust` · `just test-swift` | Rust workspace and Swift IPC integration tests, including synthetic signing and job recovery |
| `just fmt-check` · `just clippy` · `just lint-swift` · `just deny` | Formatting, lint, and dependency and license checks. Approved exceptions are recorded in [`deny.toml`](../deny.toml). |
| `just build-app` | arm64 Debug app and nested macOS code signatures |
| `just test-bundle` | Release app, DMG, PKG, bundled CLI, permissions, headless view-model behavior, LaunchAgent configuration, and version alignment |
| `just ci` | Full local pipeline, including both app configurations, installer smoke tests, and repository hygiene |

For evidence from live accounts, physical devices, and clean installations, use the [manual verification matrix](manual-tests.md). For source and artifact publishing, follow the [release process](releasing.md).
