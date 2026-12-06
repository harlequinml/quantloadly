# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.6] - 2026-12-06

### Changed

- Reuse masked log history in Privacy Mode and process new entries as they arrive.
- Buffer IPA reads and reuse extraction directories while validating archive entries.

### Tests

- Cover privacy toggles, new log entries, history trimming, and clearing the console.

## [0.1.5] - 2026-12-06

### Changed

- Enable Remote Anisette by default for new installations and honor saved settings. Display and test the daemon's configured provider list.
- Restore the last pending job when Quantloadly reopens and confirm quitting while a job uses the bundled stdio daemon.
- Show timeouts, failed status checks, reauthentication, missing IPA inputs, and disconnected devices in Auto-Refresh.
- Use patched ZIP 9.x for IPA processing and keep the demo streaming RPC in test builds.
- Remove the older-iOS compatibility switch from Advanced options. Saved recipes still apply their existing options.

### Tests

- Cover Remote Anisette consent, SMS 2FA retries, and recovery after a challenge expires.
- Verify that disabling Auto-Refresh skips device discovery and leaves due apps untouched.
- Extend macOS smoke tests to cover socket permissions, clean daemon exit, IPA inspection through the bundled CLI, and LaunchAgent wiring.

### Documentation

- Rebuild the English README and add ten translations, a user guide, and a documentation index.
- Update the implementation status, architecture notes, and publishing instructions to reflect the current code and published releases.

## [0.1.4] - 2026-12-05

### Changed

- Refined the macOS interface and design tokens: introduced discrete 7-segment certificate lifespan gauges (`QLLifespanBar`) and 6-stage pipeline progress indicators (`QLPipelineStrip`) with a restrained cobalt accent, WCAG AA semantic tone contrast across Dark and Light modes, unified secondary/icon button styles, `QLHairline` dividers, and a redesigned geometric graphite-and-cobalt app icon plus simplified settings gear icon.
- Surfaced Export IPA signing controls (`Sign exported IPA` and `Export identity`) directly on the Sideload pane when Export IPA mode is selected, and grouped Advanced options into `Metadata`, `Compatibility`, `Bundle`, and `Tweaks` subsections with aligned `Info.plist` editor columns.
- Expanded Privacy Mode to also mask device names, personal Apple Developer team names, and local `.p12`, `.mobileprovision`, hooking runtime, and tweak file paths.
- Added `⌘1`–`⌘4` pane shortcuts, `⌘↩` primary install shortcut, `⌘L` toggle back to the previous pane, automatic field focus in the Apple ID sign-in and 2FA sheet, context-menu Bundle ID copy, VoiceOver labels, and Reduce Motion support.

### Fixed

- Fixed vertical alignment of `QLSpecBadge` chips (`Exceeds N remaining`, `FairPlay encrypted`) inside `QLFlowLayout` rows, tightened badge vertical padding, and prevented `Change…` button truncation in the package inspector card.
- Fixed right-edge alignment of menu pickers, `Cancel` button truncation in the pipeline strip, email placeholder auto-linking in Apple ID sign-in, `QLSettingsRow` height inflation, non-active window vibrancy state in `QLProgressiveBlur`, and status/pluralization copy across the app and menu-bar daemon helper.

## [0.1.3] - 2026-12-05

### Changed

- Redesigned the macOS SwiftUI interface to match Apple macOS System Settings with grouped cards, unified sizing, inset footers, and progressive blur beneath the category titlebar (`scrollEdgeEffectStyle(.soft, for: .top)` on macOS 26+ with a progressive blur fallback on macOS 14–15).
- Replaced all mixed SF Symbols across the app and menu-bar daemon helper with a unified 22-icon monochrome vector SVG template pack.
- Added `NSOpenPanel` file pickers for `.p12` and `.mobileprovision` inputs in Settings, file-type filters and deduplication for tweaks, a `true`/`false` picker for `Bool` `Info.plist` overrides, and keyboard shortcuts in the Apple ID sign-in and 2FA sheet.

### Fixed

- Fixed Settings layout breakage caused by the 5-segment signing-mode picker and overflowing controls in Settings and Apps & Devices (`deviceDiscoveryError` and recovery actions moved out of the section header).
- Made global error notices visible across all sidebar panes and allowed dismissing device-discovery notices cleanly.
- Fixed duplicate refresh text (`"Renewed …"`), `"Local Mac"` connection labeling, the Pairing export guard when Local Mac is selected, non-blocking `LaunchAgentManager` registration, PlugIns toggle polarity, and active-job log scrolling in Console.

## [0.1.2] - 2026-12-05

### Changed

- Require a fresh explicit opt-in for Remote Anisette and show the provider before first sign-in.
- Select Apple Developer teams explicitly for multi-team accounts and offer separate modes for direct P12 signing and signed IPA export.
- Validate the Release bundle, DMG, PKG and version documentation in CI.

### Fixed

- Keep the Apple Developer team, bundle IDs and imported key stable during Auto-Refresh.
- Save all Auto-Refresh inputs together, guard device installations across processes, and reject stale updates to managed records.
- Recover recent job results after an IPC reconnect and show device discovery failures separately from an empty list.
- Keep Ad Hoc signing independent of saved P12 settings.

## [0.1.1] - 2026-12-05

### Changed

- Remote Anisette is enabled by default. An explicit opt-out is preserved.
- Apple ID signing can reuse a current development certificate from an exported `.p12` for the selected team.

### Fixed

- Send one SMS delivery request per action and avoid starting another challenge when completing Apple ID sign-in.
- Save a new development signing key before submitting its certificate request so it can be reused after an interruption.
- Request provisioning profiles using the final extension bundle IDs, so existing App IDs are reused when updating an installed app.

## [0.1.0] - 2026-12-05

First public release for Apple Silicon Macs. The GitHub release ships the source plus an arm64 DMG and PKG built from it; the app is ad-hoc signed and the installer containers are unsigned and unnotarized.

### Added

- SwiftUI GUI app for macOS 14+ (arm64) backed by a local Rust daemon (`quantloadlyd`) over JSON-RPC IPC (Unix-domain socket, launchd socket activation, or stdio fallback).
- IPA inspection: preflight architectures, FairPlay encryption status, PlugIns, and App IDs; bundle-metadata patching, extension removal, and user-tweak injection.
- Inside-out signing of nested `.appex`, frameworks, and dylibs; provisioning-profile verification (CMS signature, Apple certificate chain, expiry, Team/App ID rules, device UDID eligibility).
- Apple ID sign-in for free and paid accounts, including trusted-device and SMS 2FA, via Remote Anisette v3 with explicit consent; P12 certificate plus `.mobileprovision` signing as an alternative.
- USB and Wi-Fi device discovery and installation; one-second device-enumeration cache; pairing-file export.
- Background Auto-Refresh helper registered as a login item (SMAppService with `~/Library/LaunchAgents` fallback), five-minute normal checks, 30-second test mode, no polling when disabled, cross-process refresh lock and retry backoff.
- Local Mac installation of Apple Silicon iOS apps via a wrapper app.
- CLI: `quantloadlyd cli devices`, `install-signed`, `inspect`, `status`, and `profile-status`.
- Encrypted vault (AES-256-GCM, HKDF-SHA256 key from the Mac's `IOPlatformUUID` and a per-vault salt) for account material.
- Local arm64 packaging with an ad-hoc Release app, DMG, and PKG for testing (`just release-local`).
- App icon verified in the built bundle; English UI.

### Changed

- Release Quantloadly under GPL-3.0-only and distribute the v0.1.0 source through GitHub.

### Fixed

- Keep pending Apple 2FA challenges alive across IPC timeouts. Clear expired challenges and reset the verification code when the session changes.

### Security

- Dependency and license audit enforced with `cargo deny`; `clippy::unwrap_used` and `clippy::expect_used` denied in production code.
- Local IPC restricted to same-UID peers; directly bound sockets use mode `0600` inside a `0700` directory; launchd-owned sockets publish a stable symlink at `~/Library/Application Support/Quantloadly/run/d.sock`.
- Archive extraction enforces path, file-type, compression-ratio, and size checks; exports publish atomically.
- Remote Anisette requires explicit user consent and public HTTPS services; Apple-domain allow-list with bounded responses and retry backoff.
- This GitHub release does not use Apple Developer ID certificates or notarization. The attached installers contain the ad-hoc-signed app and macOS may block them.

### Documentation

- Moved the original Russian design specification under `docs/internal/` and expanded the public project documentation.

### Known limitations

- The automated suite covers signing with synthetic fixtures. The [manual verification matrix](docs/manual-tests.md) tracks live Apple services, physical devices, and Auto-Refresh across a restart.
- Local Mac install has not been verified on a SIP-enabled Mac.
- Out of scope for v0.1.0: Sparkle updates, Russian localization, custom-entitlements UI, syslog UI, the `quantloadly://` URL scheme, Apple TV/visionOS targets, Intel Macs, built-in Anisette, and any App Store DRM circumvention.

[Unreleased]: https://github.com/harlequinml/quantloadly/commits/main
[0.1.6]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.6
[0.1.5]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.5
[0.1.4]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4
[0.1.3]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.3
[0.1.2]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.2
[0.1.1]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.1
[0.1.0]: https://github.com/harlequinml/quantloadly/releases/tag/v0.1.0
