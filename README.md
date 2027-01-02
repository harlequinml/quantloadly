<div align="center">

# Quantloadly

**Install iOS apps from your Mac, and keep them working after day seven.**

<a href="https://github.com/harlequinml/quantloadly/releases/latest/download/Quantloadly-arm64.dmg"><img src="docs/assets/download.png" width="220" alt="Download for Mac"></a>

Free and open source. For Macs with Apple silicon and macOS 14 or later.

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.png">
  <img src="docs/assets/hero-light.png" alt="The Sideload screen of Quantloadly with an app ready to install, and an arrow to the same app on the Home Screen of an iPhone">
</picture></p>

</div>

Apple lets you put your own choice of apps on an iPhone or iPad with a free Apple ID, but each signature lasts seven days. Quantloadly signs an `.ipa` file, installs it over USB or Wi-Fi, and renews the signature in the background before it runs out.

## Quick start

You need an iPhone or iPad with its cable, an Apple ID, and an `.ipa` file that you are allowed to install. A separate Apple ID for sideloading is safer than your main one, and a free one is enough.

### 1. Download and open Quantloadly

[Download the DMG](https://github.com/harlequinml/quantloadly/releases/latest/download/Quantloadly-arm64.dmg), open it, and drag Quantloadly to **Applications**.

The app is not notarized by Apple, so macOS blocks it the first time:

1. Try to open Quantloadly once and close the warning.
2. Open **System Settings → Privacy & Security**, scroll down, and choose **Open Anyway**. macOS offers this button for about an hour.

<details>
<summary>Check the download first (recommended)</summary>

Run this command and compare the result with `SHA256SUMS` on the [release page](https://github.com/harlequinml/quantloadly/releases/latest):

```bash
shasum -a 256 ~/Downloads/Quantloadly-arm64.dmg
```

</details>

### 2. Connect your iPhone or iPad

Connect it with the cable, unlock it, and tap **Trust** when it asks. Its name appears at the bottom left of the Quantloadly window.

### 3. Choose the IPA file

Open **Sideload** and drop your `.ipa` file on the window. Under **Target device**, choose your iPhone or iPad.

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/choose-ipa-dark.png">
  <img src="docs/assets/choose-ipa-light.png" alt="The area of the Sideload screen that says Drop an .ipa here, with the Choose IPA button">
</picture></p>

### 4. Sign in with your Apple ID

Choose **Add Apple ID** and enter the address and password. Pick where Apple sends the verification code: **Apple device** or **SMS**.

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sign-in-dark.png">
  <img src="docs/assets/sign-in-light.png" alt="The sign-in window with fields for Apple ID and password, and a choice between Apple device and SMS">
</picture></p>

Your password goes to Apple only. Signing in also needs device data from a [Remote Anisette](SECURITY.md) server, which sees your IP address but not your password.

> [!IMPORTANT]
> If Apple refuses a sign-in, do not keep trying. Apple locks accounts after too many attempts, so Quantloadly allows 3 an hour and 6 a day. [What to do when sign-in fails](docs/usage.md#troubleshooting)

### 5. Install the app

Leave **Auto-Refresh** on and choose **Install**. Keep the device unlocked and connected until Quantloadly reports that the app is installed.

### 6. Allow the app on your device

You do this only before the first app:

1. Open **Settings → General → VPN & Device Management**, select your Apple ID, and confirm that you trust it.
2. Open **Settings → Privacy & Security → Developer Mode**, turn it on, and restart the device when asked.

The app now opens from the Home Screen.

### 7. Keep it working

In Quantloadly, open **Settings → Auto-Refresh** and check that **Enable Auto-Refresh** is on. To renew without the cable, select your device in Finder and turn on **Show this iPhone when on Wi-Fi**.

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/auto-refresh-dark.png">
  <img src="docs/assets/auto-refresh-light.png" alt="Three managed apps, each with the days left on its signature, the time of the next check, and an Auto-Refresh switch">
</picture></p>

Quantloadly starts to renew an app five days before its signature ends, even when its window is closed. The Mac must be awake and the device within reach. A notification tells how each renewal ended, so choose **Allow** when macOS asks about notifications.

### What a free Apple ID allows

| Apple's limit | What it means |
| --- | --- |
| A signature lasts 7 days | Auto-Refresh renews it. Without a renewal the app stops opening, but its data stays. |
| 10 new App IDs every 7 days | Each app uses one, and so does each extension inside it. Updates and renewals normally reuse them. |

Something went wrong? See [Troubleshooting](docs/usage.md#troubleshooting).

## More than installing

- **Update an app and keep its data.** In **Apps & Devices**, choose **Replace IPA…** and pick the new file. [How updates work](docs/usage.md#update-an-existing-installation)
- **Look inside an IPA before you install it.** See its architectures, encryption, extensions, and the number of App IDs it needs.
- **Change an app.** Edit its name, version, and Bundle ID, remove extensions, or add your own tweaks.
- **Use your own certificate.** Sign with a `.p12` file and a provisioning profile instead of an Apple ID.
- **Stay up to date.** Quantloadly looks for a new version each time you open it and installs it when you agree. [How that works](docs/usage.md#update-quantloadly)
- **Export the result.** Save a signed or unsigned IPA without installing it.
- **Work in Terminal.** The app includes [`quantloadlyd`](docs/usage.md#cli), a command-line tool.

An experimental **Local Mac** mode also runs compatible iOS apps on the Mac itself.

## Current release

Version `1.2.9` tells you how each background refresh ended and installs newer versions of Quantloadly by itself when you agree. Read the [release notes](docs/release-notes/v1.2.9.md), or get the DMG, PKG, and source code from [Releases](https://github.com/harlequinml/quantloadly/releases).

The [implementation status](docs/STATUS.md) records what has been tested, on which system, and what still needs a manual check.

## Documentation

| If you want to | Read |
| --- | --- |
| Use every signing mode, or fix a problem | [User guide](docs/usage.md) |
| Build from source or contribute | [Contributor guide](CONTRIBUTING.md) |
| See what changed | [Changelog](CHANGELOG.md) |
| Understand how it works inside | [Documentation index](docs/README.md) |
| Report a vulnerability | [Security policy](SECURITY.md) |

## License

Quantloadly is licensed under [GPL-3.0-only](LICENSE). The [third-party notices](THIRD_PARTY_LICENSES.md) list the licenses of its dependencies.

Install only apps that you have the right to use. Quantloadly does not remove App Store encryption. It is not affiliated with Apple.
