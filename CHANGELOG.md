# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.2.6] - 2026-12-28

### Changed

- The sign-in stays open when Apple does not send the SMS code. You can enter a code from an Apple device or choose another trusted number without typing the password again. Before, the sign-in ended with an error.
- The code entry says where an iPhone shows a verification code when none appears by itself.

## [1.2.5] - 2026-12-28

### Changed

- Sign-in tries each configured Anisette server once. It moves on when a server does not answer or Apple refuses the device identity registered through it. A password or account error still ends the sign-in at once.
- The first sign-in after this update registers a new device identity with Apple.

### Fixed

- Sign-in no longer fails with HTTP 503. Apple refuses the outdated Mac identity that public Anisette servers advertise, so the app now sends a current one from its protocol profile.
- Sign-in requests name the app. Without a name Apple has answered since 2026-12-25 that the account details are wrong (`-20970`).
- When Apple refuses the device identity (`-29004`), the message says so and no longer calls the sign-in service unavailable.
- An installation that stops after the device received the request is reported as unconfirmed unless the device itself refused the app. Before, a locked or disconnected device could show it as failed while Auto-Refresh waited for a check, and a refusal could show as unconfirmed.
- IPA files and tweaks with read-only files can be modified and signed. Before, patching stopped with "Permission denied".
- A job refused because too many are running can be repeated. Before, the repeated request was accepted and nothing ran.
- A setting changed while the app reloads its data keeps the new value.
- Loading teams and loading or revoking certificates wait up to 3 minutes for Apple. Before, they stopped after 45 seconds, which could also end a sign-in waiting for its code.
- Certificate management opened from the Settings window no longer opens in the main window too.

## [1.2.4] - 2026-12-24

### Changed

- The first session after an update runs its own daemon while the background services are registered again. The app asks before you quit during a job, because the job would stop.

### Fixed

- After an update the app registers its socket agent and Auto-Refresh helper again. Before, macOS kept the settings of the version that had registered them, so an app updated in place to 1.2.3 still installed and exported at background priority.
- Login agents that another version saved in `~/Library/LaunchAgents` are replaced before the app connects to them, also when Auto-Refresh is off.
- A copy opened from the disk image no longer rewrites login agents in `~/Library/LaunchAgents` that belong to an installed copy.

## [1.2.3] - 2026-12-24

### Added

- A notice reports a finished installation, update or export. It offers **Show in Finder** for an exported IPA and says where to trust the developer on the device.

### Changed

- Installations and exports run at normal priority when macOS starts the daemon. Before, they ran in the background: exporting a 296 MiB test IPA took 10 to 12 seconds instead of 2.5.
- Scheduled refreshes run at background priority. The call meant to do this had no effect.
- A daemon that is stopped during a job waits up to 15 seconds for the job to record its result. Before, the app could stay marked as unconfirmed, which pauses its Auto-Refresh.

### Fixed

- Two copies of the Auto-Refresh helper that start at the same moment no longer both quit.
- Changing the name of an app also replaces the translated names inside the IPA.
- When Apple refuses a Bundle ID, the message no longer blames the App ID limit. A rejected password is no longer reported as an expired session.
- A refresh summary or a request to check an installation no longer pushes the bottom of the window out of view. The problem was seen on macOS 27.3.
- After a failed inspection the window no longer shows an endless progress indicator.
- Login agents that another version saved in `~/Library/LaunchAgents` are replaced.
- **Replace IPA…** offers only IPA files. Certificates show a readable expiration date.
- Refresh results, saved refresh errors and export options are translated into Russian.

## [1.2.2] - 2026-12-22

### Fixed

- Updating Quantloadly in place now replaces the Auto-Refresh helper that is already running. Before, the previous version kept running until the next login. A refresh in progress finishes first.
- An app opened right after an update no longer stays connected to the daemon of the previous version, unless it may still own an unfinished job.
- **Stop helper** also cancels a pending restart of the helper.

## [1.2.1] - 2026-12-22

### Added

- **Try again** resumes an app whose Auto-Refresh stopped on an error, using the saved IPA. Turning Auto-Refresh for the app off and on does the same.

### Changed

- Auto-Refresh keeps retrying after problems that are fixed outside the app: an untrusted device, Developer Mode off, no free space, Apple app and App ID limits, and an unavailable Anisette server.

### Fixed

- Apple responses with HTTP 429, and Developer Services responses with HTTP 500, 502 and 504, are treated as temporary.
- Turning Auto-Refresh off while an app is being installed no longer marks it as replaced or loses its new signing dates.
- A slow request no longer stops the fallback daemon during an installation. Device queries end after 30 seconds.
- Cancelling a refresh before the next app starts no longer reports the finished app as uncertain.
- Replacing an outdated login agent waits for the old one to stop, and a failed replacement is attempted again.
- Dropping a file other than an IPA shows a message and keeps the current package. Startup removes stale inspection folders.
- Improved the contrast of warnings in Review and translated the remaining helper messages.

## [1.2.0] - 2026-12-20

### Changed

- Auto-Refresh uses expiry only. The threshold menu offers 120 to 6 hours in steps of six. Legacy minute intervals and the diagnostic override are retired.
- Redesigned the macOS sidebar, IPA picker, signing controls, settings and console. Added keyboard access through menu commands.
- Reduced redundant IPA extraction, database queries, log processing and icon memory use.

### Fixed

- Isolated corrupt retry records so other apps can refresh. Excluded local Mac identifiers regardless of case and normalized account matching for reauthentication.

## [1.1.0] - 2026-12-17

### Security and reliability

- Provisioning profiles: verify the CMS signer chain to an Apple root, the signing certificate against its private key and validity dates, one team across all profiles, and extension Bundle ID prefixes. Choose the leaf certificate from a `.p12` that also carries its chain.
- Installation: roll back the install journal only on a verdict from the device's installer. Any other failure after transfer starts is recorded as unknown, and automatic retries stay blocked until you confirm the result. Locks are released explicitly, which removes the spurious "device busy" refusals seen while other processes started.
- Database: upgrade the schema from 2 to 3 after writing a checked backup (`state.db.schema2-<time>.bak`, newest three kept). A failed backup leaves the database unchanged. See [Restore the database](docs/usage.md#restore-the-database).
- Vault: an unreadable vault reports `VAULT_UNREADABLE`, Auto-Refresh pauses affected apps for sign-in, and `quantloadlyd cli vault-recover --confirm` renames the files instead of deleting them.
- Tweak packages: the outer `.deb` container is read by a bounded parser (a damaged header could stop the daemon), links inside frameworks and bundles are kept only when they stay inside the bundle, hard links and name conflicts are refused, an existing library that differs is never replaced, and libraries without arm64 code are refused.
- Protocol profile: builds can pin up to four keys for rotation, imports can carry `expires_at`, a damaged stored profile no longer stops the daemon, and `quantloadlyd cli profile-reset --confirm` returns to the built-in profile. Official builds pin no key.

### Changed

- App Groups: show the groups found in the IPA signature, pass requested groups only to extensions that used groups, and check each extension profile's grant.
- Signing in again keeps a recent free-team App ID count from Apple instead of resetting it to 10.
- Russian interface: about 130 more strings, localized explanations for all 45 daemon error codes and job stages, and checks that keep new interface text in the catalog. Daemon diagnostics stay in English under **Details**.
- VoiceOver skips decorative app icons next to app names.
- Dependencies updated within Rust 1.89 compatibility, including `serde` 1.0.230 (1.0.229 was yanked).

### Development

- `cargo-fuzz` targets for IPA, provisioning profiles, `.deb`, Mach-O, IPC and signed protocol profiles. CI checks Rust 1.89 for all targets, translation coverage and license-version drift.

## [1.0.1] - 2026-12-13

- Reuse app and extension identifiers on Apple ID updates, including custom IDs retained without Auto-Refresh. Reject conflicting teams and identifiers before provisioning.
- Journal replacements, pause stale inputs and block automatic retries after an uncertain device result. Report partial and busy refreshes and use the earliest verified expiry.
- Add package-specific edits, nested profile selection, device events, per-app refresh, cache size, replacement, installation history, optional alerts, independent helper controls and redacted diagnostic export.
- Add a Russian string catalog and [Russian installation and recovery guide](docs/usage.ru.md).

## [1.0.0] - 2026-12-11

First major public release for Apple Silicon Macs (`macOS 14+`). GitHub Releases distributes tagged source alongside the arm64 DMG and PKG installers containing the ad-hoc-signed app (unsigned and unnotarized installer containers).

### Added

- SwiftUI macOS app (`Quantloadly`) backed by a local Rust daemon (`quantloadlyd`) over JSON-RPC IPC (launchd socket activation, private Unix-domain socket, or stdio fallback), with pending job and installation error recovery across restarts.
- IPA inspection (architectures, FairPlay encryption, PlugIns, and App IDs), bundle-metadata patching, extension removal, tweak injection, inside-out nested signing, and provisioning-profile verification (CMS signature, Apple certificate chain, expiry, Team/App ID rules, and device UDID checks).
- Apple ID sideloading for free and paid accounts with Remote Anisette v3 enabled by default, trusted-device and SMS 2FA (reusing Apple's initial challenge SMS without duplicate sends), Apple Development certificate reuse/import, key-preserving sign-out, and `.p12` + `.mobileprovision` signing.
- USB and Wi-Fi device discovery and installation, Local Mac wrapper installation for compatible iOS apps, pairing-file export, and CLI commands (`devices`, `install-signed`, `inspect`, `status`, `profile-status`).
- Background Auto-Refresh login-item helper (`SMAppService` with `~/Library/LaunchAgents` fallback) with a 120-hour default refresh threshold, per-device locking, record revision checks, retry backoff, and Privacy Mode log masking.
- Local arm64 DMG and PKG packaging with `SHA256SUMS` generation and automated bundle smoke checks.

### Security

- Encrypted vault (`AES-256-GCM`, `HKDF-SHA256` key derived from `IOPlatformUUID` and a per-vault salt) for account material, same-UID `0600` local IPC sockets, Apple-domain allow-list with bounded responses, atomic file exports, and archive path/ratio/size validation.
- Dependency and license audit enforced with `cargo deny` (`serde_json` updated to `1.0.157`), `clippy::unwrap_used` and `clippy::expect_used` denied in production code, and repository hygiene checks blocking installers and signing material from git tracking.

### Known limitations

- Automated checks cover signing and daemon behavior with synthetic fixtures; live Apple accounts, physical devices, and Auto-Refresh across restarts are tracked in the [manual verification matrix](docs/manual-tests.md).
- Local Mac install has not been verified on a SIP-enabled Mac.
- Out of scope for v1.0.0: Sparkle updates, non-English app UI localization, custom-entitlements UI, syslog UI, the `quantloadly://` URL scheme, Apple TV/visionOS targets, Intel Macs, built-in Anisette, and any App Store DRM circumvention.

[1.2.6]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.6
[1.2.5]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.5
[1.2.4]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.4
[1.2.3]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.3
[1.2.2]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.2
[1.2.1]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.1
[1.2.0]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.0
[1.1.0]: https://github.com/harlequinml/quantloadly/releases/tag/v1.1.0
[1.0.1]: https://github.com/harlequinml/quantloadly/releases/tag/v1.0.1
[1.0.0]: https://github.com/harlequinml/quantloadly/releases/tag/v1.0.0
