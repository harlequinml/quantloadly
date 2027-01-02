# User guide

Installing your first app? Start with the [Quick start](../README.md#quick-start).

[Project overview](../README.md) · [Downloads](https://github.com/harlequinml/quantloadly/releases) · [Source builds](../CONTRIBUTING.md#build-and-test)

## Install and sign

For an iPhone or iPad, connect by USB first, unlock the device, and accept its trust prompt. To use Wi-Fi later, enable the device's Wi-Fi connection in Finder and keep the Mac and device on the same network. In Quantloadly, open **Sideload**, load an IPA, select the target, and choose the signing mode.

| Mode | When to use it |
| --- | --- |
| **Apple ID sideload** | Sign and provision using an Apple ID. Sign in, complete trusted-device or SMS verification if prompted, and choose a team if the account offers several. The default mode supports free and paid accounts. |
| **.p12 + provisioning profile** | Supply a signing identity in a password-protected `.p12` and a corresponding `.mobileprovision` file in Settings. The profile must cover the app, certificate, and target device. |
| **Normal install** | Install an already-signed IPA without re-signing it. The target must accept its existing signature and provisioning. |
| **Ad-hoc sign** | Apply an ad-hoc signature for local use. Use Apple ID or P12 provisioning to sign for iPhone or iPad. |
| **Export IPA** | Save the processed IPA instead of installing it. Enable **Sign exported IPA** and choose **Export identity** when you need a new signature. |

Use the experimental **Local Mac** target for a compatible Apple Silicon iOS app. This creates a wrapper on the Mac. Check [implementation status](STATUS.md) for the remaining SIP-enabled verification.

## Update an existing installation

Choose the same device, original IPA bundle identifier and Apple Developer team. The review shows the signed identifier and an estimate of new App IDs. Clear a conflicting manual ID. Quantloadly reuses the stored identifier, including a custom one, and restores extension IDs by relative bundle path. New extensions and identifiers absent from Apple's current list can require registration. Only Apple can confirm available slots.

If an app was installed by version 1.0.0 with a custom ID and has no saved record, check the installed ID under **Apps & Devices → Installed** and enter it once in **Advanced options → Bundle ID** before signing. Quantloadly remembers it even if you disable Auto-Refresh or remove the cached inputs.

**Replace IPA…** checks the original ID, opens Sideload and enables refresh for the new source. Review the settings and complete the installation. A failed transfer leaves the old source available. If the outcome is uncertain, check the installed version first. A manual reinstall of the correct version reconciles the local record. **Normal install** preserves the original bytes. For P12 signing choose missing extension profiles in Review. Profiles must cover the installed IDs.

## Set up Auto-Refresh

Enable **Settings → Auto-Refresh → Enable Auto-Refresh** and keep refresh enabled for the managed app. Use **Register** in Settings if the background services are inactive. Approve them under **System Settings → General → Login Items** if macOS requests approval. The helper can check eligible apps after you close the GUI. The target device must be reachable when a refresh runs.

Refresh all and individual refresh skip unconfirmed and replaced installations. The earliest verified profile or certificate expiry drives the deadline. The scheduled time is the earliest eligible attempt. The helper checks every five minutes while enabled and requires a reachable device.

A notification tells how each background refresh ended, with the reason if an app was not refreshed. macOS asks once whether Quantloadly may send notifications. Attempts that fail for the same reason are announced once a day. Turn the results off with **Background refresh results**. **Expiry and action alerts** are separate and off by default.

If an error stops one app, fix the cause shown under it and choose **Try again**. Turning Auto-Refresh for the app off and on has the same effect. Both use the saved IPA.

Choose **Refresh threshold** in the Auto-Refresh pane. The menu has 20 choices, from 120 down to 6 hours in six-hour steps. With 24 hours selected, an app expiring Friday at noon becomes eligible Thursday at noon, subject to the 12-hour cooldown and retry delays. The default is 120 hours. Use **Refresh all** for a manual attempt.

## Permissions

**Settings → Permissions** lists what macOS has to allow.

| Permission | What it is for |
| --- | --- |
| Notifications | The results of background refreshes and the optional alerts. Refreshes work without it. |
| Background activity | Refreshes while the window is closed and after a restart. macOS lists it under **Login Items**. |
| Local network | Shown only with **Allow custom local Anisette**. macOS does not tell apps whether it is allowed. iPhone and iPad over Wi-Fi do not need it. |

**Request** shows the prompt of macOS. It appears only once. After a refusal the button opens the page of System Settings where you can allow it.

## Update Quantloadly

Quantloadly asks GitHub for the latest release each time you open it. If a newer one exists, a window offers it. **Update** downloads the disk image, checks it, replaces the app and opens it again. Accounts, apps and settings stay. To check by hand, choose **Quantloadly → Check for Updates…** or use the button in **Settings → Services**. An update does not start during a job or a sign-in.

If the app cannot replace itself, it opens the checked disk image in Finder. Quit Quantloadly and drag the new version to **Applications**. This happens when the app was installed from the PKG, runs from the disk image, or macOS refuses the change.

## CLI

The app bundles `quantloadlyd` under `Quantloadly.app/Contents/MacOS/`. A source build also exposes it at `target/debug/quantloadlyd` after `just build-rust`. Run the binary by path, or add its directory to your shell's `PATH` to use these examples.

```sh
quantloadlyd cli devices
quantloadlyd cli inspect APP.ipa
quantloadlyd cli install-signed APP.ipa --udid DEVICE_UDID
quantloadlyd cli status
quantloadlyd cli profile-status
quantloadlyd cli vault-recover --confirm
quantloadlyd cli profile-reset --confirm
```

- `devices` lists USB and Wi-Fi devices. `status` reports Auto-Refresh settings, connected devices, and managed apps. Both accept `--json`.
- `inspect` reports architectures, FairPlay encryption, extensions, and App IDs.
- `install-signed` uses the IPA's existing signature. Provide the target UDID to select a specific device.
- `profile-status` reports the active Apple protocol profile. See [signed imports](protocol-profile.md).
- `vault-recover --confirm` renames a vault that this Mac cannot decrypt with an `.unreadable-*` suffix, so you can sign in again. It changes nothing when the vault opens.
- `profile-reset --confirm` removes an imported protocol profile. The daemon uses its built-in profile after the next start.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Device missing | Unlock it, confirm the trust prompt and USB cable, and check Finder. For Wi-Fi, verify prior USB pairing and the Finder setting. |
| Apple does not send the SMS code | Apple can temporarily refuse to send codes to a phone number. It does not say why, and repeated requests may make the wait longer. Enter a code from an Apple device instead: on an iPhone open **Settings → your name → Sign-In & Security → Get Verification Code**. Without such a device, try again later, for example the next day. |
| Apple does not accept the password | Show the password with the eye button and check the keyboard language. Then sign in with the same password at [account.apple.com](https://account.apple.com): after an account was unlocked, its password may have changed. Try again in the app only once it works there. |
| Sign-in is paused | Apple locks accounts after too many sign-ins in a short time, so the app limits them: 3 an hour and 6 a day for one Apple ID, and a longer wait after each refusal. Wait until the time in the message. Resetting Anisette or restarting does not shorten the pause. |
| Apple has locked the Apple ID | Unlock it at [iforgot.apple.com](https://iforgot.apple.com). Some users of other sideloading apps found the account unlocked there and had to change its password. Then wait a day and sign in once. Do not try other sideloading apps in between: Apple counts their sign-ins too. Use a separate Apple ID for sideloading. |
| Sign-in stalls or fails | Check the Remote Anisette provider and consent in Settings. If using a self-hosted localhost or LAN server, opt in to **Allow custom local Anisette** and enter its URL in Settings. Review which data the provider receives and complete any 2FA prompt. See the [security policy](../SECURITY.md). |
| Apple reports an existing certificate or pending request | If you have its private key, import the exported `.p12` in Settings and enable **Use with Apple ID**. Otherwise use **Manage…** in Settings (or **Manage Certificates** on the error notice) to inspect and revoke an unused Apple Development certificate, or review pending requests in your Apple Developer account or Xcode before retrying. |
| Device disconnected before upload | Auto-Refresh checks connectivity for up to 8 seconds before preparing each app. When opening the upload connection, it allows up to 30 seconds to reconnect. Unlock the device and connect it over USB. If the timeout expires before transfer, wait for the device to appear and choose **Refresh all**. |
| Auto-Refresh is inactive | Choose **Try again** if the app shows an error. Check global and per-app settings, agent registration, macOS approval, and whether the target device is reachable. |
| macOS blocks the download | The installers contain an ad-hoc-signed app and lack Apple notarization. First verify the SHA-256 digest published on the release page. If it matches, try to open the app once, then choose **Open Anyway** in **System Settings → Privacy & Security**. macOS offers the button for about an hour. You can also use a [source build](../CONTRIBUTING.md#build-and-test). |
| The installed app does not open on the device | On the device, open **Settings → General → VPN & Device Management**, select the developer and confirm trust. The device may need an internet connection for this or ask for a restart. Also turn on **Settings → Privacy & Security → Developer Mode**. |
| Apple refuses the Bundle ID | The identifier may belong to another team. For an update, select the team that signed the installed copy. For a new installation, enter a different ID in **Advanced options → Bundle ID**. |
| Vault fails after moving to another Mac | Its key is tied to the original Mac. Auto-Refresh pauses affected apps and asks you to sign in. Quit Quantloadly, run `quantloadlyd cli vault-recover --confirm`, then sign in again. The old files stay in place under a new name. |
| Quantloadly fails after an update with a database error | Before a schema upgrade Quantloadly saves `state.db.schema<N>-<time>.bak` next to `state.db` and keeps the three newest copies. See [Restore the database](#restore-the-database). |

## Data and uninstall

Quantloadly keeps its SQLite database, vault, managed app inputs, logs, and socket state under `~/Library/Application Support/Quantloadly`. Treat exported pairing records as credentials wherever you save them.

1. Open Quantloadly Settings and select **Unregister** to remove the socket agent and scheduling helper. They are registered through `SMAppService` or as per-user plists in `~/Library/LaunchAgents`.
2. Quit Quantloadly and remove `Quantloadly.app` from its installation location.
3. If you also want to delete local accounts, preferences in the database, and managed app files, remove `~/Library/Application Support/Quantloadly`.

## Restore the database

On first start Quantloadly upgrades a database of version 1.0.x from schema 2 to 3. Before the upgrade it writes a checked copy, `state.db.schema2-<time>.bak`, in `~/Library/Application Support/Quantloadly`. If the upgrade fails, the database is left unchanged and the error is shown.

To go back to the saved copy, for example before reinstalling 1.0.1:

1. In Settings, select **Unregister**, then quit Quantloadly. Check that no `quantloadlyd` process is running.
2. In `~/Library/Application Support/Quantloadly`, move `state.db`, `state.db-wal` and `state.db-shm` to a separate folder. Do not delete them until the restored state works.
3. Copy the chosen `.bak` file to `state.db`.
4. Start the version that matches the copy. 1.0.1 opens a schema 2 copy; 1.1.0 or later upgrades it again.

Earlier versions refuse a schema 3 database instead of changing it.

## App Groups

For Apple ID signing enter the complete comma-separated set of groups for the main App ID. Leave the field empty to avoid changing group membership. A foreground job reuses matching team groups, creates missing groups and submits the complete list. Include previously required groups. Apple-side changes may survive a failed installation. Extensions need their own grants. Background refresh checks the profile without registering groups.
