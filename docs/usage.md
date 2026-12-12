# User guide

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

For apps installed with 1.0.0, Quantloadly reads an existing managed-app record, including a paused one. If you used a custom ID without a saved record, check the installed ID under **Apps & Devices → Installed**. Enter it once in **Advanced options → Bundle ID** before signing. Version 1.0.1 remembers it even if you disable Auto-Refresh or remove the cached inputs.

**Replace IPA…** checks the original ID, opens Sideload and enables refresh for the new source. Review the settings and complete the installation. A failed transfer leaves the old source available. If the outcome is uncertain, check the installed version first. A manual reinstall of the correct version reconciles the local record. **Normal install** preserves the original bytes. For P12 signing choose missing extension profiles in Review. Profiles must cover the installed IDs.

## Set up Auto-Refresh

Enable **Settings → Auto-Refresh → Enable Auto-Refresh** and keep refresh enabled for the managed app. Use **Register** in Settings if the background services are inactive. Approve them under **System Settings → General → Login Items** if macOS requests approval. The helper can check eligible apps after you close the GUI. The target device must be reachable when a refresh runs.

Refresh all and individual refresh skip unconfirmed and replaced installations. The earliest verified profile or certificate expiry drives the deadline. The scheduled time is the earliest eligible attempt. The helper checks periodically and requires a connected device. The one-minute interval is under Diagnostics. Alerts are off by default. Login registration, helper process, icon visibility and scheduling have separate controls.

## CLI

The app bundles `quantloadlyd` under `Quantloadly.app/Contents/MacOS/`. A source build also exposes it at `target/debug/quantloadlyd` after `just build-rust`. Run the binary by path, or add its directory to your shell's `PATH` to use these examples.

```sh
quantloadlyd cli devices
quantloadlyd cli inspect APP.ipa
quantloadlyd cli install-signed APP.ipa --udid DEVICE_UDID
quantloadlyd cli status
quantloadlyd cli profile-status
```

- `devices` lists USB and Wi-Fi devices. `status` reports Auto-Refresh settings, connected devices, and managed apps. Both accept `--json`.
- `inspect` reports architectures, FairPlay encryption, extensions, and App IDs.
- `install-signed` uses the IPA's existing signature. Provide the target UDID to select a specific device.
- `profile-status` reports the compiled-in Apple protocol profile.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Device missing | Unlock it, confirm the trust prompt and USB cable, and check Finder. For Wi-Fi, verify prior USB pairing and the Finder setting. |
| Sign-in stalls or fails | Check the Remote Anisette provider and consent in Settings. Review which data the provider receives and complete any 2FA prompt. See the [security policy](../SECURITY.md). |
| Apple reports an existing certificate or pending request | If you have its private key, import the exported `.p12` in Settings and enable **Use with Apple ID**. Otherwise review the existing certificate or request in your Apple Developer account or Xcode before retrying. |
| Auto-Refresh is inactive | Check global and per-app settings, agent registration, macOS approval, and whether the target device is reachable. |
| macOS blocks the download | The installers contain an ad-hoc-signed app and lack Apple notarization. Verify the SHA-256 digest published on the release page and use a [source build](../CONTRIBUTING.md#build-and-test) if needed. |
| Vault fails after moving to another Mac | Its key is tied to the original Mac. Keep the original state and set up a fresh profile on the new Mac. |

## Data and uninstall

Quantloadly keeps its SQLite database, vault, managed app inputs, logs, and socket state under `~/Library/Application Support/Quantloadly`. Treat exported pairing records as credentials wherever you save them.

1. Open Quantloadly Settings and select **Unregister** to remove the socket agent and scheduling helper. They are registered through `SMAppService` or as per-user plists in `~/Library/LaunchAgents`.
2. Quit Quantloadly and remove `Quantloadly.app` from its installation location.
3. If you also want to delete local accounts, preferences in the database, and managed app files, remove `~/Library/Application Support/Quantloadly`.
