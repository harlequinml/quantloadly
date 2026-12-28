# Quantloadly implementation status

[Project overview](../README.md) · [Changelog](../CHANGELOG.md) · [Manual verification matrix](manual-tests.md)

[**v1.2.5**](https://github.com/harlequinml/quantloadly/releases/tag/v1.2.5) is the latest published Apple Silicon release. It includes tagged source archives and arm64 DMG and PKG assets. The app is ad-hoc signed and the DMG and PKG containers are unsigned and unnotarized.

## Version 1.2.6

A refused SMS no longer ends the sign-in. The daemon keeps the challenge open and asks the trusted devices for a code if the account has any. This was added after Apple answered a real sign-in with 1.2.5 with "Verification codes can't be sent to this phone number at this time" (`-28248`), which also confirmed that Apple accepted the password without HTTP 503. The new behavior has not been checked with a real account. The database remains at schema 3. See the [release notes](release-notes/v1.2.6.md).

## Version 1.2.5

The database remains at schema 3. See the [release notes](release-notes/v1.2.5.md).

Sign-in uses a current Mac identity, names the app and tries each configured Anisette server once. On 2026-12-28 this was checked against Apple's live service with a fictitious account, up to Apple's answer about the account. HTTP 503 no longer appeared. Apple still refused most device identities registered through public servers (`-29004`): 8 of 9 in the last checks. A sign-in may therefore need several tries. Sign-in with a real account, the SMS code and installation have not been checked with this change.

The outcome shown for an interrupted installation now follows the same rule as the install journal: only a verdict of the device installer counts as a failure.

## Version 1.2.4

After an update in place the app registers its background services again, so launchd uses their new settings. In that first session the app runs its own daemon. The database remains at schema 3. See the [release notes](release-notes/v1.2.4.md).

## Version 1.2.3

Installations and exports run at normal priority when launchd starts the daemon, and a notice reports a finished job. Two helpers that start together no longer both quit. The database remains at schema 3. See the [release notes](release-notes/v1.2.3.md).

## Version 1.2.2

Updating the app in place replaces the running Auto-Refresh helper and does not keep using the previous daemon. The database remains at schema 3. See the [release notes](release-notes/v1.2.2.md).

## Version 1.2.1

Auto-Refresh keeps retrying after device, account-limit and temporary Apple errors, and an app stopped by another error can be resumed with **Try again**. The database remains at schema 3. See the [release notes](release-notes/v1.2.1.md).

## Version 1.2.0

The macOS app groups settings by task and supports opening an IPA with ⌘O. Auto-Refresh uses the earliest verified expiry, with a default window of 120 hours. The menu offers six-hour steps down to 6 hours. Existing minute schedules are ignored. The database remains at schema 3. See the [release notes](release-notes/v1.2.0.md).

## Version 1.1.0

Version 1.1.0 was published on 2026-12-17. See the [release notes](release-notes/v1.1.0.md) and [changelog](../CHANGELOG.md).

On first open the database migrates from schema 2 to 3 inside an immediate transaction, after a checked `VACUUM INTO` backup. Installation identities and retry records move out of general settings. The migration preserves signed identifiers, extension mappings and pending flags. Earlier builds reject the newer schema. See [Restore the database](usage.md#restore-the-database).

The daemon handles concurrent IPC, shares device notifications and keeps separate limits for jobs and log streams. The UI includes certificate management with explicit revocation confirmation, an opt-in local Anisette endpoint, App Groups review and Russian text for every daemon error code. The Swift package builds the GUI and helper alongside the IPC library.

Six [fuzz targets](../fuzz/Cargo.toml) exercise IPA inspection, signed provisioning profiles, DEB packages, Mach-O parsing, JSON-RPC requests and signed protocol profiles. Inputs that once failed are kept as regression tests. The normal test suite includes loopback HTTP and WebSocket fixtures.

## Changes in 1.0.1

Version 1.0.1 remembers Apple signing identities across manual updates, including installations with Auto-Refresh off. The scheduler excludes replaced and unconfirmed installations. The GUI offers per-app refresh, IPA replacement, an estimate of new identifiers, storage usage, recent installation history, optional alerts and nested P12 profile selection. The published 1.0.0 artifacts predate these changes. See [manual checks for the new build](manual-tests.md#update-acceptance).

Automated tests cover log privacy, Remote Anisette consent, SMS 2FA retry and expiry recovery, disabled Auto-Refresh, socket and bundle behavior, and LaunchAgent wiring. The automated checks use synthetic inputs and local fixtures.

## Compatibility and verification

The app targets Apple Silicon and macOS 14 or later. The documented local build and packaging environment is macOS 27.3 on arm64 with SIP disabled, Xcode 27.3, and Rust 1.100.1. The automated checks run locally. The GitHub Actions workflow has been disabled since 2026-12-24. On an earlier build the maintainer confirmed the end-to-end workflow on a clean Mac with SIP and Gatekeeper enabled. The [manual verification record](manual-tests.md#maintainer-verification) documents the scope.

| Area | Implemented | Pending manual verification |
| --- | --- | --- |
| Daemon and GUI | SwiftUI app and local Rust daemon, protocol handshake, launchd socket activation, stdio fallback, bounded jobs, and reconnect recovery | On-demand launchd socket wake across clean OS profiles |
| Devices | USB and Wi-Fi discovery and install, Local Mac wrapper, pairing export and backend injection, and backend syslog | Pairing scenarios and a SIP-enabled Local Mac launch |
| Apple ID | Free and paid account path, Remote Anisette enabled by default on new installations, trusted-device and SMS challenges, team selection, and development certificate import or creation | Session-expiry recovery against live Apple services |
| IPA | Archive checks, metadata patches, signed and unsigned export, inside-out signing, and CMS, certificate, entitlement, and device checks for imported profiles | Entitlement and App ID migration outside the tested app |
| Auto-Refresh | Scheduling helper, saved install inputs and identity, per-device locking, record revision checks, retries, and no polling while globally disabled | Background notification delivery across configurations |
| Packaging | arm64 Debug/Release builds, app icon, and DMG/PKG smoke checks | Runtime coverage across the supported OS range |

Version 1.2.0 includes a Russian string catalog for the interface, every daemon error code and job stages. Technical diagnostics remain in English. See the [Russian guide](usage.ru.md). Sparkle, custom-entitlements and syslog UI, the `quantloadly://` URL scheme, Intel Macs, Apple TV, visionOS, built-in Anisette, and App Store DRM removal are outside the current release scope. Signed protocol imports require a build with a pinned key. See the [protocol profile reference](protocol-profile.md).

## Automated checks

| Command | Coverage |
| --- | --- |
| `just test-rust` · `just test-swift` | Rust workspace and Swift desktop, helper and IPC integration tests, including synthetic signing and job recovery |
| `just fmt-check` · `just clippy` · `just lint-swift` · `just deny` | Formatting, lint, and dependency and license checks. Approved exceptions are recorded in [`deny.toml`](../deny.toml). |
| `just build-app` | arm64 Debug app and nested macOS code signatures |
| `just test-bundle` | Release app, DMG, PKG, bundled CLI, permissions, headless view-model behavior including log privacy, LaunchAgent configuration, and version alignment |
| `just ci` | Full local pipeline, including both app configurations, installer smoke tests, and repository hygiene |

For evidence from live accounts, physical devices, and clean installations, use the [manual verification matrix](manual-tests.md). For source and artifact publishing, follow the [release process](releasing.md).

## Local verification of 1.2.6

On 2026-12-28 the 1.2.6 working tree passed on macOS 27.3 arm64: 241 Rust tests (the same two ignored), 44 Swift tests and 17 Release bundle, DMG and PKG smoke checks, plus the Debug app build, formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck`, `gitleaks` and the hygiene checks.

The refusal of an SMS was tested against local stand-ins for Apple and the daemon. The maintainer's sign-in with 1.2.5 and a real account got past the password and ended with Apple's refusal to send an SMS (`-28248`). Completing a sign-in with a code, physical devices, updating an installed copy to 1.2.6 and VoiceOver were not checked. The new code entry was not looked at on screen. The Rust 1.89 check was not run, because that toolchain is not installed on this Mac. See "Refused SMS" and "Sign-in after an update" in the [repeatable scenarios](manual-tests.md#repeatable-scenarios).

## Local verification of 1.2.5

On 2026-12-28 the 1.2.5 working tree passed on macOS 27.3 arm64: 239 Rust tests (the same two ignored), 43 Swift tests and 17 Release bundle, DMG and PKG smoke checks, plus the Debug app build, formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck`, `gitleaks` and the hygiene checks.

- **Sign-in.** A fictitious account was used against Apple's live service. The 1.2.4 code got HTTP 503. The new code reached Apple's answer about the account in one of two runs. In the other one Apple refused all three device identities (`-29004`).
- **Regression tests.** The tests for read-only IPA files and for a setting changed during a reload were also run without their fixes and failed.

The Rust 1.89 check was not run, because that toolchain is not installed on this Mac. A real Apple ID, the SMS code, physical devices, updating an installed copy to 1.2.5 and VoiceOver were not checked. See the [checks for 1.2.5](manual-tests.md#checks-for-125).

## Local verification of 1.2.4

On 2026-12-24 the 1.2.4 working tree passed on macOS 27.3 arm64: 232 Rust tests (the same two ignored), 41 Swift tests and 17 Release bundle, DMG and PKG smoke checks, plus formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck`, `gitleaks` and the hygiene checks. The Rust sources are those of 1.2.3, whose release commit passed the Rust 1.89 check.

- **The problem.** On the maintainer's Mac 1.2.3 had been installed over an earlier version. The system log shows that macOS reported both services to the new app as enabled. launchd still used `spawn type = background` and `exit timeout = 5`, the settings of the earlier registration.
- **launchd.** A temporary job was removed and loaded again with other settings. launchd used the new settings and created a new socket. A program that launchd started afterwards received the new socket path.
- **The renewal.** Its steps, refusals by macOS and an interrupted run are tested against a stand-in for macOS.

Registering the services again through `SMAppService` was not run on a real update. Live Apple accounts, physical devices, a restart of the Mac and VoiceOver were not checked. See the [checks for 1.2.4](manual-tests.md#checks-for-124).

## Local verification of 1.2.3

On 2026-12-24 the 1.2.3 working tree passed on macOS 27.3 arm64: 232 Rust tests (the same two ignored), 32 Swift tests and 17 Release bundle, DMG and PKG smoke checks, plus formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck`, `gitleaks` and the hygiene checks. Three more checks used isolated copies with synthetic data:

- **Export time.** The 1.2.2 Release daemon exported a 296 MiB IPA with an ad-hoc signature in 2.5 s at normal or utility priority and in 10.5 to 12.2 s at background priority.
- **Helper start.** Two copies of the helper were started together, 0.05 seconds apart and 0.3 seconds apart, five times each. Only the first copy stayed every time. With the 1.2.2 helper both copies quit in all five starts made together.
- **Interface.** The main window, the app list, the certificate list and the settings were drawn offscreen, in Russian with the light appearance and in English with the dark one. The main window and the console were also drawn at the smallest size with a notice. The sidebar list is missing from such pictures.

The daemon under launchd with its new settings, live Apple accounts, physical devices, installing 1.2.3 over an earlier version and VoiceOver were not checked. On the release commit GitHub Actions passed the Rust 1.89 check, and its main job did not start. See the [checks for 1.2.3](manual-tests.md#checks-for-123).

## Local verification of 1.2.2

On 2026-12-22 the 1.2.2 working tree passed on macOS 27.3 arm64: 227 Rust tests (the same two ignored), 27 Swift tests and 16 Release bundle, DMG and PKG smoke checks, plus formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck`, `gitleaks`, and the hygiene checks. The launcher code was run in a test bundle with its own identifier: it kept a current helper, replaced one whose file had changed, and waited for a busy one. Installing 1.2.2 over an earlier version, a daemon left from another release, physical devices and VoiceOver were not checked. GitHub Actions passed on the release commit, including the Rust 1.89 check.

On the maintainer's Mac the installed 1.2.1 app recorded two completed installations with a live Apple ID on 2026-12-22. The device model, iOS version and connection type were not recorded.

## Local verification of 1.2.1

On 2026-12-22 the 1.2.1 working tree passed on macOS 27.3 arm64: 227 Rust tests (the same two ignored), 25 Swift tests and 16 Release bundle, DMG and PKG smoke checks, plus formatting, Clippy, SwiftLint strict, Cargo Deny, fuzz target compilation, the Keychain feature, `shellcheck` and the hygiene checks. Resuming a stopped app was also exercised over RPC on the Release daemon with a synthetic record. The updated CI and Dependabot configuration has not run on GitHub. Physical devices, live Apple accounts, replacement of an outdated login agent and VoiceOver were not checked.

## Local verification of 1.2.0

On 2026-12-20 the 1.2.0 release tree passed local verification on macOS 27.3 arm64 with Xcode 27.3 and Rust 1.100.1: 219 Rust tests (two ignored: the live Wi-Fi test and the manual scheduler benchmark), 22 Swift tests, and 16 Release bundle, DMG and PKG smoke checks. SwiftLint strict reported no violations. Cargo Deny passed (`advisories ok, bans ok, licenses ok, sources ok`). Compiling the six parser fuzz targets (`fuzz/Cargo.toml --locked --bins`), `ql-store --features keychain`, `shellcheck scripts/*.sh`, `gitleaks`, and catalog/error/license checks (514 Russian catalog entries, 45 error codes, 18 documented crate versions) also passed. A full `just ci` rerun after updating `fuzz/Cargo.lock` was skipped. Signing and installing with live Apple accounts, physical devices, Auto-Refresh across a reboot, and VoiceOver were not manually verified on this build; see the [manual verification matrix](manual-tests.md).

## Local verification of 1.1.0

On 2026-12-17 the 1.1.0 working tree passed `just ci` on macOS 27.3 arm64 with Xcode 27.3 and Rust 1.100.1: 212 Rust tests (one live Wi-Fi test skipped), 21 Swift tests and 16 bundle checks. The Rust suite also passed three more parallel runs, two single-threaded runs and a run on Rust 1.89. SwiftLint strict reported no violations. Cargo Deny passed with 31 duplicate-version warnings; ten known advisories reached through apple-codesign and idevice remain under documented exceptions. Six fuzz targets ran with AddressSanitizer; one crash in `.deb` parsing was found and fixed. The optional Keychain feature built and passed its tests. Physical-device and live Apple checks for this version are listed in the [manual verification matrix](manual-tests.md#checks-for-110).
