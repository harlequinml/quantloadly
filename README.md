<div align="center">
  <img src="macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>Sign, install, and refresh iOS apps from your Mac.</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">Download</a> ·
    <a href="#quick-start">Quick start</a> ·
    <a href="docs/README.md">Documentation</a>
  </p>
</div>

**English** · [中文](docs/i18n/README.zh-CN.md) · [繁體](docs/i18n/README.zh-TW.md) · [日本語](docs/i18n/README.ja.md) · [한국어](docs/i18n/README.ko.md) · [Deutsch](docs/i18n/README.de.md) · [Français](docs/i18n/README.fr.md) · [Polski](docs/i18n/README.pl.md) · [Português](docs/i18n/README.pt-BR.md) · [Українська](docs/i18n/README.uk.md) · [Русский](docs/i18n/README.ru.md)

Quantloadly is an open-source sideloader for **Apple Silicon Macs running macOS 14 or later**. Its native SwiftUI app uses a local Rust daemon, `quantloadlyd`, to process IPA files and communicate with iPhones and iPads.

## Download

**Version `1.2.0`.** Quantloadly ships exclusively through [GitHub Releases](https://github.com/harlequinml/quantloadly/releases) as source, an arm64 DMG, and an arm64 PKG. Both installers contain the ad-hoc-signed app. The DMG and PKG are unsigned and there is no Apple notarization. Verify the published SHA-256 digests or [build from source](CONTRIBUTING.md#build-and-test).

**New in 1.2.0** — Auto-Refresh runs before expiry only. Choose a threshold from 120 to 6 hours in six-hour steps. Saved minute intervals are ignored. [Release notes](docs/release-notes/v1.2.0.md)

## Quick start

1. Open `Quantloadly.app`. Connect an unlocked iPhone or iPad by USB and tap **Trust** on the device when prompted.
2. Open **Sideload**, select your `.ipa`, and choose the target device.
3. Sign in with an Apple ID and complete trusted-device or SMS two-factor authentication if prompted. Remote Anisette is enabled by default on new installations and can be turned off in Settings. You can also use a `.p12` certificate with a matching `.mobileprovision` profile.
4. Start the installation. For Wi-Fi use, enable the device's Wi-Fi connection in Finder after USB pairing.

## Update an installed app

Keep the installed copy on your device. Select the new IPA with the same original Bundle ID, device and Apple Developer team. Check the final ID in **Review** and choose **Update**. For a managed app, **Apps & Devices → Replace IPA…** starts this flow. Existing registrations are reused. A new extension or an ID missing from Apple's list may still require a slot.

When upgrading from 1.0.1, Quantloadly backs up local data before the schema upgrade. See [Restore the database](docs/usage.md#restore-the-database). If you used a custom ID in 1.0.0 without a saved Auto-Refresh record, enter that ID once before signing. See the [upgrade guide](docs/usage.md#update-an-existing-installation).

## What you can do

| Workflow | Capabilities |
| --- | --- |
| **Prepare an IPA** | Inspect architectures, FairPlay encryption, extensions, and App IDs. Edit bundle metadata, remove unsupported extensions, and inject user-supplied tweaks. |
| **Sign and export** | Sign nested extensions, frameworks, and libraries before the main app. Install with Apple ID or P12 signing, or export an IPA with optional signing. |
| **Install and refresh** | Install to an iPhone or iPad over USB or Wi-Fi. The optional login-item helper schedules Auto-Refresh for eligible apps while the GUI is closed. |
| **Work locally** | Use the experimental **Local Mac** mode to wrap a compatible iOS app for Apple Silicon, export a device pairing record, or inspect an IPA from the CLI. |

## Verification

Automated checks cover IPC, synthetic signing fixtures, and macOS build and installer smoke tests. On an earlier build, the maintainer manually confirmed installation on a clean Mac with SIP and Gatekeeper enabled, Apple ID sign-in and both 2FA methods, USB installation, and Wi-Fi Auto-Refresh after reboot with the GUI closed and app data preserved. Signing with a real P12 and Apple-issued profiles for an app with extensions also passed. See the [verification status](docs/STATUS.md) for the recorded scope and remaining scenarios.

## Documentation

- [Руководство на русском](docs/usage.ru.md) · The main screens also support Russian.
- [User guide](docs/usage.md) for signing modes, CLI commands, and troubleshooting
- [Contributing](CONTRIBUTING.md) for source builds, development tools, and local checks
- [Changelog](CHANGELOG.md) for release history and work on `main`
- [Documentation index](docs/README.md) for architecture, IPC, and publishing

## Security and license

Use legally obtained IPAs you are authorized to sign. Quantloadly detects FairPlay encryption and leaves it intact. Keep credentials, private keys, provisioning profiles, pairing records, and signing artifacts private. To report a vulnerability, follow the [security policy](SECURITY.md).

Quantloadly is open source under [GPL-3.0-only](LICENSE). See the [third-party notices](THIRD_PARTY_LICENSES.md) for dependency licenses.
