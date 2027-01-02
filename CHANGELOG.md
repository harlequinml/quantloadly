# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.2.10] - 2027-01-02

### Added

- **Settings → Permissions** shows in one place what macOS has to allow: notifications and background activity, and the local network if a custom Anisette server is used. **Request** shows the system prompt. After a refusal a button opens the right page of System Settings.

### Fixed

- The app connects to its background service again. It refused the connection, because macOS opens the socket of the service as root, and started its own process instead. An installation now goes on when you quit the app, and its result appears when you open it again. This starts with the second launch after the update.
- The app hands the background service copies of the files you choose, so macOS does not ask for access to Downloads, Desktop or Documents. An exported IPA is moved to the place you chose.
- Removing the background services while the app is open leaves the app working. They cannot be removed during an installation or a sign-in.
- The first request for notifications no longer appears together with the offer of an update. Replacing the app could close the unanswered request, and macOS then blocked the notifications without a hint in the app.

## [1.2.9] - 2027-01-02

Version 1.2.8 was a local test build and was not published.

### Added

- A notification tells how each background refresh ended: which apps were refreshed, or why one was not. It is on by default and can be turned off in **Settings → Auto-Refresh**. A click opens Quantloadly. Retries that fail for the same reason are announced once a day. Privacy Mode leaves out the app names.
- Quantloadly looks for a newer release on GitHub each time you open it and offers to install it. It checks the download against the checksum published by GitHub, replaces the app and opens it again. **Check for Updates…** in the app menu and in **Settings → Services** checks at any time.

### Changed

- The README has a quick start from the download to the first installed app, with pictures of the app.
- The code for installation, signing and the daemon's commands is split into smaller parts. The app behaves as before. New tests run whole Apple ID installations and refreshes against a local stand-in for Apple and a simulated iPhone.

### Removed

- Translations of the README and of the user guide. The documentation is in English only. The app itself keeps its Russian interface.

## [1.2.7] - 2027-01-02

### Added

- Limits that keep Apple from locking the account. One Apple ID can be used for 3 sign-ins an hour and 6 a day, and a Mac for 6 and 12 with all accounts. After Apple refuses a sign-in, the next one has to wait: 1 minute, 15 minutes, then a day after wrong account details; 1 hour, then a day after a refused verification; a day after a lock. Refusals that Apple does not explain count like wrong details. The limits survive a restart and apply across processes. During a pause nothing is sent, and the message says when to try again.
- At most 5 codes by SMS or call can be requested in an hour and 10 in a day for one Apple ID.
- At most two new device identities are presented to Apple in one sign-in (three right after an update from 1.2.4 or earlier), and six are registered in a day.
- The password can be shown while typing. The sign-in window warns about a space at its ends and about characters outside the English layout, and shows Apple's number when Apple refuses the account details.
- The sign-in window links to iforgot.apple.com when Apple has locked the account.

### Changed

- Sign-in starts with the Anisette server that worked last, instead of waiting for a slow one each time.
- One click on "Sign in" makes Apple check the password once before the verification code. No error starts another check.
- The third wrong code within a day ends the sign-in, even if the codes were typed in different sign-ins. So does a code that Apple accepts without counting it, because each further code would cost another check of the password.
- A fault after an accepted code ends the sign-in: the code cannot be used again, and each retry checked the password anew.
- Another SMS can be requested a minute after the last one.
- A refused password no longer hides the reason: if Apple refuses the sign-in before it checks the password, the message says so.
- Installations and Auto-Refresh never replace the saved device identity. If a server does not know it, the other configured servers are asked. If none knows it, the app asks to sign in again.
- The SMS request matches the login before it: it names the same Xcode version and uses its own one-time password from the Anisette server.
- When Apple accepts the password but answers the request for a code with HTTP 401, the sign-in ends and nothing more is sent. Before, the code entry stayed open and "Send code" repeated a request that could not succeed.
- The sign-in stays open when Apple does not pass the request for a code on to the trusted devices. A code can still be read in the settings of an iPhone.

### Fixed

- The proof of the password is sent once. Before, HTTP 503 in answer to it made the app send it up to three times.
- A lock is recognized when Apple reports it with the number for wrong account details (`-20970`) or in answer to a verification request.
- When Apple pauses verification codes for an account, the app stops asking for them and for SMS. Before, this counted as a wrong code.
- A device identity that Apple no longer takes (`-22410`) is replaced at the next sign-in.
- The app does not sign in through an earlier background service that lacks these limits.
- Login requests no longer carry a serial number. Other clients report that since 2027-01-01 Apple answers them with `-20970`, as if the account details were wrong. The number is now sent when a device identity is registered, where its absence makes Apple refuse most identities (`-29004`).
- One dropped connection no longer ends an installation. The app asks once more for lists and profiles. If the answer to an App ID registration is lost, it checks whether Apple registered the ID before it tries again.
- Apple has 45 seconds instead of 20 to answer a Developer Services request, and the error says whether the time ran out, the connection failed or it was closed.
- Requests to Apple use the short user agent `akd/1.0`. Other clients report that Apple closes the connection on the longer one.
- A code can be entered when Apple reports that it already sent one (HTTP 412) or that it sends no new one for now (`-22979`, `-22981`). Before, "Verify" stayed disabled.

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
- Add a Russian string catalog and a Russian installation and recovery guide.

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

[1.2.10]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.10
[1.2.9]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.9
[1.2.7]: https://github.com/harlequinml/quantloadly/releases/tag/v1.2.7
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
