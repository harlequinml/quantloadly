# Architecture

[Documentation index](README.md) · [IPC reference](ipc.md) · [Security policy](../SECURITY.md)

## Processes

| Process | Role | Lifetime |
| --- | --- | --- |
| `Quantloadly.app` | SwiftUI interface. Sends JSON-RPC requests and shows job progress. Holds no Apple credentials and opens no database. | While the window or menu is open |
| `quantloadlyd` | Rust daemon and CLI. Owns the SQLite database and the vault, talks to Apple and to devices, signs and installs IPAs. | Started by launchd on the first socket connection; exits when idle. Without a registered agent, the GUI starts it over stdio. |
| `QuantloadlyDaemon.app` | Login-item helper inside the app bundle. Checks Auto-Refresh state and asks the daemon to refresh due apps. | From login while Auto-Refresh is registered; independent of the GUI |

The GUI reaches the daemon through a per-user Unix socket (`0600`; the peer must be the same user, or root for the socket that launchd opens). The helper runs `quantloadlyd` commands. After an update the app registers both services again, because macOS keeps the launchd settings that they were registered with. See [ADR 0004](adr/0004-ipc-and-launchd-lifecycle.md).

## Local data

Everything lives in `~/Library/Application Support/Quantloadly` (mode `0700`).

| Item | Contents |
| --- | --- |
| `state.db` (SQLite, WAL, schema 3) | Accounts without secrets, managed apps, signed identifiers, extension mappings, install journal, refresh retries, job state, settings and the imported protocol profile |
| `state.db.schema<N>-<time>.bak` | Checked copy written before a schema upgrade; the three newest are kept |
| `vault.enc`, `.vault_key*` | Apple session material and development keys, AES-256-GCM. The key is derived from the Mac's `IOPlatformUUID` and a stored salt. |
| `gui-files` | Copies of the files for a running job or inspection, and an export that is not finished. Removed when the job ends. |
| Managed inputs | Copies of the IPA, tweaks and edit recipe for each app with Auto-Refresh, so a refresh repeats the original build |

## Permissions

macOS grants notifications to the helper, and only the helper can ask for them or read the answer. The app and the helper exchange four distributed notifications, defined in `Sources/IPCClient/NotificationAccess.swift`: `query`, `request`, `invite` and `report`. Any process of the user can send them, so they carry only the state. `invite` allows the first prompt. The app sends it only when it has no update to offer, because replacing the app ends the helper, and macOS then appears to take an unanswered prompt for a refusal.

macOS lets the app open a file that the user chose, and a child process may open it too. The background service is a program of its own and would need separate access to Downloads, Desktop and Documents, asked for again after each update because of the ad-hoc signature. The app therefore copies the chosen files to `gui-files` first (`AppViewModel+AgentFiles.swift`). On one APFS volume the copies take no extra space. The service writes an export there as well, and the app moves it to the chosen place, if necessary at its next launch.

## Updating the app

`Sources/Updates` asks the GitHub API for the latest release once per launch of the GUI, or when the user checks by hand. The helper never checks. A release is offered only if it is newer, not a draft or a preview, and its disk image is published in this repository with a SHA-256 digest. The app compares size and digest, copies the app out of the image, and checks its Bundle ID, version, signature and minimum macOS version. Then it exchanges the two bundles in one step, quits and lets a shell command remove the previous version and open the new one. That launch registers the services again. Where the app may not replace itself, it opens the checked image in Finder.

The signature is ad-hoc and does not name a developer, so the origin of an update rests on HTTPS and the GitHub account of the project.

## Signing an update

An update reuses the identity recorded for the installed app: original and signed Bundle IDs, extension IDs by path, team and Apple ID. Before contacting Apple the daemon checks that the selected team and identifiers match that record, so an update does not register a second App ID. Provisioning profiles are verified (CMS signature, Apple chain, validity, team, device) and nested bundles are signed inside out before the main app.

## Auto-Refresh

1. The helper checks every 300 seconds while Auto-Refresh is on, and does nothing while it is globally off.
2. An app is due when Auto-Refresh is on for it, its status is active, no install result is pending, any retry delay has passed, it was not refreshed in the last 12 hours, and its earliest certificate or profile expiry falls within the refresh window (6–120 hours in six-hour steps, default 120). Apps on one device are refreshed one at a time.
3. The daemon checks that the device is reachable for up to 8 seconds before it prepares the app, then rebuilds the IPA from the saved inputs with the same identifiers. Scheduled refreshes run at background priority. Jobs started in the app do not.
4. If the device drops after packaging, the daemon allows up to 30 seconds to reconnect before transfer. When a device is reachable over both USB and Wi-Fi, USB is used.
5. After transfer starts, only a verdict from the device installer counts as a failure. Any other interruption marks the result unknown, and automatic retries stop until the user checks the device.

Failures are recorded per app:

| Status | Cause | What happens |
| --- | --- | --- |
| `needs_reauth` | Expired or rejected Apple session, or a vault this Mac cannot decrypt | Paused until the user signs in again |
| `fatal_error` | Damaged IPA, invalid profile or certificate, changed signing identity, a Bundle ID that Apple refuses, or another error that a retry cannot fix | Waits until the user chooses **Try again**, turns Auto-Refresh for the app off and on, or replaces the IPA |
| `active` | Unreachable or untrusted device, Developer Mode off, no free space, an Apple app or App ID limit, Anisette unavailable, the daily limit on new device identities, or a passing Apple error (HTTP 429 or 5xx) | Retried after 5 minutes, doubling up to about 10.7 hours |

Turning Auto-Refresh off, for one app or globally, stops a running refresh before installation. Once the device has the new build, its signing dates are saved in any case.

## Upgrading and restoring data

On first open a newer daemon migrates the database inside one transaction, after writing and checking a backup. An older daemon refuses a newer schema instead of changing it. See [Restore the database](usage.md#restore-the-database) and, for the vault, [Troubleshooting](usage.md#troubleshooting).
