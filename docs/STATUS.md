# Quantloadly implementation status

[Project overview](../README.md) · [Changelog](../CHANGELOG.md) · [Manual verification matrix](manual-tests.md)

[**v1.0.1**](https://github.com/harlequinml/quantloadly/releases/tag/v1.0.1) is the published Apple Silicon release. It includes tagged source archives and arm64 DMG and PKG assets. The app is ad-hoc signed and the DMG and PKG containers are unsigned and unnotarized. See the [release notes](release-notes/v1.0.1.md) for the changes in that tag.

## Changes in 1.0.1

Version 1.0.1 remembers Apple signing identities across manual updates, including installations with Auto-Refresh off. The scheduler excludes replaced and unconfirmed installations. The GUI offers per-app refresh, IPA replacement, an estimate of new identifiers, storage usage, recent installation history, optional alerts and nested P12 profile selection. The published 1.0.0 artifacts predate these changes. See [manual checks for the new build](manual-tests.md#update-acceptance).

Automated tests cover log privacy, Remote Anisette consent, SMS 2FA retry and expiry recovery, disabled Auto-Refresh, socket and bundle behavior, and LaunchAgent wiring. The automated checks use synthetic inputs and local fixtures.

## Compatibility and verification

The app targets Apple Silicon and macOS 14 or later. The documented local build and packaging environment is macOS 27.2.1 on arm64 with SIP disabled, Xcode 27.2, and Rust 1.100.1. GitHub Actions runs the automated pipeline on the `macos-15` runner. On an earlier build the maintainer confirmed the end-to-end workflow on a clean Mac with SIP and Gatekeeper enabled. The [manual verification record](manual-tests.md#maintainer-verification) documents the scope.

| Area | Implemented | Pending manual verification |
| --- | --- | --- |
| Daemon and GUI | SwiftUI app and local Rust daemon, protocol handshake, launchd socket activation, stdio fallback, bounded jobs, and reconnect recovery | USB wake independently of the tested reboot workflow |
| Devices | USB and Wi-Fi discovery and install, Local Mac wrapper, pairing export and backend injection, and backend syslog | Pairing scenarios and a SIP-enabled Local Mac launch |
| Apple ID | Free and paid account path, Remote Anisette enabled by default on new installations, trusted-device and SMS challenges, team selection, and development certificate import or creation | Session-expiry recovery against live Apple services |
| IPA | Archive checks, metadata patches, signed and unsigned export, inside-out signing, and CMS, certificate, entitlement, and device checks for imported profiles | Entitlement and App ID migration outside the tested app |
| Auto-Refresh | Scheduling helper, saved install inputs and identity, per-device locking, record revision checks, retries, and no polling while globally disabled | Background notification delivery across configurations |
| Packaging | arm64 Debug/Release builds, app icon, and DMG/PKG smoke checks | Runtime coverage across the supported OS range |

Version 1.0.1 includes a Russian string catalog for the main flows, settings, common errors and helper. Some diagnostics remain in English. See the [Russian guide](usage.ru.md). Sparkle, custom-entitlements and syslog UI, the `quantloadly://` URL scheme, Intel Macs, Apple TV, visionOS, built-in Anisette, and App Store DRM removal are outside the current release scope. Runtime Apple protocol updates remain pending. See the [protocol profile reference](protocol-profile.md).

## Automated checks

| Command | Coverage |
| --- | --- |
| `just test-rust` · `just test-swift` | Rust workspace and Swift IPC integration tests, including synthetic signing and job recovery |
| `just fmt-check` · `just clippy` · `just lint-swift` · `just deny` | Formatting, lint, and dependency and license checks. Approved exceptions are recorded in [`deny.toml`](../deny.toml). |
| `just build-app` | arm64 Debug app and nested macOS code signatures |
| `just test-bundle` | Release app, DMG, PKG, bundled CLI, permissions, headless view-model behavior including log privacy, LaunchAgent configuration, and version alignment |
| `just ci` | Full local pipeline, including both app configurations, installer smoke tests, and repository hygiene |

For evidence from live accounts, physical devices, and clean installations, use the [manual verification matrix](manual-tests.md). For source and artifact publishing, follow the [release process](releasing.md).

## Local verification of the update

On 2026-12-13 the 1.0.1 release build passed 145 Rust tests, 14 Swift IPC tests and 15 bundle checks on macOS 27.2.1 arm64. Debug and Release signatures, installer checksums, Clippy, formatting and repository hygiene passed. SwiftLint reported nine file-length warnings. Cargo Deny passed under the existing policy with 31 duplicate-version and nine wildcard warnings. The optional Keychain feature compiled separately.

Before the version bump, the local binary in an isolated profile detected a paired device over Wi-Fi. The IPC service acknowledged device subscription and cancellation and exited cleanly. No physical installation, account login, live App ID change, notification delivery, login registration or reboot was performed. The registration and replacement tests use fixtures. The existing manual record predates this build.

### Archive measurement

The release-mode [measurement example](../crates/ql-ipa/examples/measure_archive.rs) unpacked a synthetic stored ZIP containing one 512 MiB random asset, then either repacked and read the output or streamed the original asset into a discard callback. Three alternating runs used 1 MiB chunks. The median elapsed time from `/usr/bin/time -l` was 0.27 s for standard and 0.18 s for streaming. Peak resident memory was 3,457,024 and 4,587,520 bytes respectively. Temporary payloads occupied about 1,024 and 512 MiB respectively, excluding the original archive, small metadata files and filesystem overhead. These results exclude signing, networking and device installation.

To reproduce, create a synthetic IPA with `Payload/Demo.app/Info.plist` and an uncompressed 512 MiB `Payload/Demo.app/Assets.car`. Run the following in the checkout.

```sh
cargo build --locked --release -p ql-ipa --example measure_archive
/usr/bin/time -l target/release/examples/measure_archive standard sample.ipa
/usr/bin/time -l target/release/examples/measure_archive streaming sample.ipa
```
