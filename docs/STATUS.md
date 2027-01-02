# Quantloadly implementation status

[Project overview](../README.md) · [Changelog](../CHANGELOG.md) · [Manual verification matrix](manual-tests.md)

[**v1.2.7**](https://github.com/harlequinml/quantloadly/releases/tag/v1.2.7) is the latest published Apple Silicon release. It includes tagged source archives and arm64 DMG and PKG assets. The app is ad-hoc signed and the DMG and PKG containers are unsigned and unnotarized.

## Version 1.2.7

Since 2027-01-01 Apple refuses login requests that carry a serial number (`-20970`), and it closes the connection on the long user agent. Both facts come from measurements by other projects ([Sidelight](https://github.com/second-light/Sidelight/blob/main/docs/apple-changes.md), [iloader 1690](https://github.com/nab138/iloader/issues/1690)). Version 1.2.7 sends neither. Sign-in also limits itself, because repeated attempts can contribute to a locked Apple ID. Work on this project must not test against Apple's live login. The database remains at schema 3. See the [release notes](release-notes/v1.2.7.md) and the [changelog](../CHANGELOG.md).

On 2027-01-02 the maintainer used 1.2.7 builds with live Apple IDs on macOS 27.3 arm64:

- Apple accepted the password, sent an SMS and accepted its code. With another account Apple refused to send the SMS (`-28248`).
- After old development certificates were revoked, Apple issued a new one.
- One installation stopped because Developer Services did not answer the registration of an App ID. The cause is not known. The app now repeats requests that change nothing, and checks the list of App IDs before it registers one again. Only a local server tested this recovery.
- The final build then recorded two completed installations on a physical iPhone, with Auto-Refresh on for both apps. The device model, iOS version and connection type were not recorded.

Apple refuses many device identities registered through public Anisette servers (`-29004`): 8 of 9 in the checks of 2026-12-28. A sign-in may therefore need several tries.

The [changelog](../CHANGELOG.md) describes earlier versions. Their verification records are in [this file at tag v1.2.6](https://github.com/harlequinml/quantloadly/blob/v1.2.6/docs/STATUS.md).

## Compatibility and verification

The app targets Apple Silicon and macOS 14 or later. The documented local build and packaging environment is macOS 27.3 on arm64 with SIP disabled, Xcode 27.3, and Rust 1.100.1. The automated checks run locally. The GitHub Actions workflow has been disabled since 2026-12-24. On an earlier build the maintainer confirmed the end-to-end workflow on a clean Mac with SIP and Gatekeeper enabled. The [manual verification record](manual-tests.md#maintainer-verification) documents the scope.

| Area | Implemented | Pending manual verification |
| --- | --- | --- |
| Daemon and GUI | SwiftUI app and local Rust daemon, protocol handshake, launchd socket activation, stdio fallback, bounded jobs, and reconnect recovery | On-demand launchd socket wake across clean OS profiles. Renewal of the background services on a real update |
| Devices | USB and Wi-Fi discovery and install, Local Mac wrapper, pairing export and backend injection, and backend syslog | Pairing scenarios and a SIP-enabled Local Mac launch |
| Apple ID | Free and paid account path, Remote Anisette enabled by default on new installations, trusted-device and SMS challenges, team selection, and development certificate import or creation | Completing a sign-in with a code from a trusted device on the current version. Session-expiry recovery against live Apple services |
| IPA | Archive checks, metadata patches, signed and unsigned export, inside-out signing, and CMS, certificate, entitlement, and device checks for imported profiles | Entitlement and App ID migration outside the tested app. Tweak frameworks and App Groups on a device |
| Auto-Refresh | Scheduling helper, saved install inputs and identity, per-device locking, record revision checks, retries, and no polling while globally disabled | Refresh after a reboot on the current version. Background notification delivery across configurations |
| Interface | English and Russian, including every daemon error code and job stage. Technical diagnostics remain in English. | VoiceOver |
| Packaging | arm64 Debug/Release builds, app icon, and DMG/PKG smoke checks | Runtime coverage across the supported OS range |

Sparkle, custom-entitlements and syslog UI, the `quantloadly://` URL scheme, Intel Macs, Apple TV, visionOS, built-in Anisette, and App Store DRM removal are outside the current release scope. Signed protocol imports require a build with a pinned key. See the [protocol profile reference](protocol-profile.md).

## Automated checks

| Command | Coverage |
| --- | --- |
| `just test-rust` · `just test-swift` | Rust workspace and Swift desktop, helper and IPC integration tests, including synthetic signing and job recovery. Whole Apple ID installations, updates and refreshes run against a local stand-in for Developer Services and a simulated iPhone |
| `just fmt-check` · `just clippy` · `just lint-swift` · `just deny` | Formatting, lint, and dependency and license checks. Approved exceptions are recorded in [`deny.toml`](../deny.toml). |
| `cargo check --manifest-path fuzz/Cargo.toml --bins` | Compilation of the six [fuzz targets](../fuzz/Cargo.toml). Not part of `just ci`. |
| `just build-app` | arm64 Debug app and nested macOS code signatures |
| `just test-bundle` | Release app, DMG, PKG, bundled CLI, permissions, headless view-model behavior including log privacy, LaunchAgent configuration, and version alignment |
| `just ci` | Full local pipeline, including both app configurations, installer smoke tests, and repository hygiene |

For evidence from live accounts, physical devices, and clean installations, use the [manual verification matrix](manual-tests.md). For source and artifact publishing, follow the [release process](releasing.md).

## Local verification of 1.2.7

On 2027-01-02 the 1.2.7 working tree passed on macOS 27.3 arm64: 268 Rust tests (two ignored: the live Wi-Fi test and the manual scheduler benchmark), 52 Swift tests and 17 Release bundle, DMG and PKG smoke checks, plus the Debug app build, formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck`, `gitleaks` and the hygiene checks.

The daemon of the release also passed 36 cases against a local stand-in for Apple and an Anisette server, with all other network access blocked. They include complete sign-ins with an SMS and with a code from a trusted device, both of Apple's password schemes, wrong account details, locked accounts before and after a restart, HTTP 401, 429 and 503 at different steps, refused and stale device identities, wrong codes over several sign-ins, codes paused by Apple, and simultaneous sign-ins from one and from two processes.

A code from a trusted device with a live account, an Auto-Refresh of the installed apps, a refresh after a reboot, and VoiceOver were not checked. The Rust 1.89 check was not run, because that toolchain is not installed on this Mac. See the [repeatable scenarios](manual-tests.md#repeatable-scenarios).
