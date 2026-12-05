<p align="center">
  <img src="macos/Quantloadly/Resources/IconSource/iconwhitebackground.png" width="128" alt="Quantloadly icon">
</p>

# Quantloadly

Quantloadly is a native, open-source iOS sideloader for Apple Silicon Macs. A SwiftUI app drives a Rust daemon (`quantloadlyd`) over a local JSON-RPC IPC channel to inspect and patch IPAs, sign them with an Apple ID or a P12 certificate, install over USB or Wi-Fi, and keep sideloaded apps refreshed. It is built for macOS 14 and later on arm64.

## Status

**Developer preview.** Version `0.1.4` ships the source plus an arm64 DMG and PKG on the GitHub release. The app uses an ad-hoc signature, and the installers are not notarized. Building from source is the fully documented path.

See [implementation status](docs/STATUS.md) for verification details and [release process](docs/releasing.md) for publishing source releases with optional local installers.

## Features

- **IPA inspection and patching** — preflight architectures and FairPlay encryption, patch bundle metadata, remove unsupported extensions, and inject user-supplied tweaks.
- **Inside-out signing** — sign nested `.appex`, frameworks, and dylibs from the inside out, with CMS and Apple certificate-chain verification for provisioning profiles.
- **Apple ID and P12 signing** — free or paid Apple ID sign-in (including trusted-device and SMS 2FA), or a `.p12` certificate with a `.mobileprovision` profile.
- **USB and Wi-Fi install** — enumerate and install to connected iOS/iPadOS devices over either transport.
- **Auto-Refresh** — a login-item helper refreshes eligible managed apps in the background, including with the GUI closed.
- **Local Mac install** — run Apple Silicon iOS apps locally from a wrapper app.
- **Pairing export** — export pairing records for use with other tools.
- **CLI** — `quantloadlyd` exposes device listing, signed-IPA install, IPA inspection, daemon status, and protocol-profile status.

## Install

The GitHub release attaches an arm64 DMG and PKG built from the tagged source. They are ad-hoc signed and not notarized, so macOS may block them; verify the SHA-256 digests published in the release and prefer building from source if your Mac refuses the installers. No Apple Developer Program membership, Developer ID certificate, or notarization is required to use or contribute to the source project.

## Quick start

1. Build the app with `just build-app` (Debug) or `./scripts/release.sh --local` (Release app, DMG, and PKG).
2. Launch `Quantloadly.app` from the build output.
3. Connect an iPhone or iPad over USB, unlock it, and trust the Mac when prompted.
4. Select an IPA in the app.
5. Sign in with an Apple ID (or choose a P12 certificate and `.mobileprovision`) when prompted, and complete any 2FA challenge on a trusted device or by SMS.
6. Install to the connected device.

To run an Apple Silicon iOS app on the Mac itself, use the **Local Mac** install option instead of a device install. Local Mac installs require a SIP-enabled Mac for full verification and have not been validated there yet.

## Compatibility

| Configuration | Status |
|---|---|
| macOS 27.2.1 arm64, SIP disabled — build, launch, IPC, DMG/PKG, icon, login-item registration | Verified locally |
| macOS 14 / 15 / 26 | Not yet verified |
| SIP-enabled clean Mac / Gatekeeper | Pending |
| USB install | Not yet verified on device |
| Wi-Fi install | Not yet verified on device |
| Wi-Fi refresh | Not yet verified on device |
| Auto-Refresh after reboot | Implemented; pending signed-install verification |
| Free Apple ID | Implemented; live verification pending |
| Paid Apple Developer account | Implemented; live verification pending |
| SMS / trusted-device 2FA | Implemented; live verification pending |
| P12 + `.mobileprovision` | Implemented; synthetic vectors only |
| Local Mac install | Implemented; SIP-enabled verification pending |
| App icon | Verified in bundle |

## Requirements

- Apple Silicon Mac (arm64), macOS 14 or later.
- Xcode 16.4 or later (CI uses 16.4; local verification ran on Xcode 27.2).
- Rust 1.89 or later (CI pins 1.100.1).
- XcodeGen 2.49.0.
- SwiftLint 0.65.1.
- cargo-deny 0.22.2.
- `just` 1.59 or later.

## Build and verify

Run the full local CI pipeline:

```sh
just ci
```

This covers Rust formatting, clippy (`-D warnings`), the Rust test suite, `cargo deny`, Swift IPC tests, SwiftLint, the arm64 Debug app build with nested ad-hoc signatures, the Release app/DMG/PKG build, installer smoke checks (`just test-bundle`), and the repository hygiene check.

Build a local Release app plus installers:

```sh
just release-local
# or equivalently
./scripts/release.sh --local
```

Artifacts:

- `macos/Quantloadly/build/Build/Products/Release/Quantloadly.app`
- `build/Quantloadly-arm64.dmg`
- `build/Quantloadly-arm64.pkg`

**Debug and Release builds.** `just build-app` produces an arm64 Debug app with ad-hoc signatures for development and IPC tests. `just release-local` produces an optimized Release app, DMG, and PKG for local use with ad-hoc signatures and bundle and version checks.

## CLI

The Rust binary doubles as the daemon and a command-line tool:

```sh
quantloadlyd cli devices            # list connected USB/Wi-Fi devices
quantloadlyd cli install-signed APP.ipa --udid <UDID>   # install an already-signed IPA
quantloadlyd cli inspect APP.ipa     # preflight an IPA: architectures, encryption, extensions, App IDs
quantloadlyd cli status              # Auto-Refresh settings, devices, managed apps
quantloadlyd cli profile-status      # compiled-in Apple protocol-profile status
```

`install-signed` expects a signed IPA; it does not perform signing itself. Use the GUI or the signing APIs for unsigned IPAs.

## Data and uninstall

Application state lives in `~/Library/Application Support/Quantloadly` (SQLite database, logs, IPC socket, exported pairing records, and the encrypted vault). Auto-Refresh uses a login item registered through `SMAppService`, with a `~/Library/LaunchAgents` fallback.

To uninstall:

1. Remove the login item in **System Settings → General → Login Items** (or unload it with `launchctl bootout gui/$(id -u)/<label>` for the relevant `com.quantloadly.*` label).
2. Delete `Quantloadly.app` from `/Applications` (or your build directory).
3. Optionally remove `~/Library/Application Support/Quantloadly`.

**Vault caveat:** the vault is encrypted with a key derived from the Mac's hardware UUID and a per-vault salt. It is not portable between Macs, and same-user processes can derive the key. See [SECURITY.md](SECURITY.md).

## Troubleshooting

- **Login item does not appear or will not start** — approve Quantloadly in **System Settings → General → Login Items**, then relaunch the app. Registration may require a signed app bundle.
- **macOS blocks an ad-hoc build** — local builds are not notarized or Gatekeeper-validated. Prefer building from source. If you choose to run an ad-hoc build, use macOS's documented approval flow only after verifying that you trust the source and artifact; do not disable Gatekeeper globally.
- **No device found** — unlock the iPhone/iPad, tap **Trust** on the device, check the cable, and confirm the device is visible in Finder. Wi-Fi installs require the device to have been paired over USB first.
- **Apple ID sign-in fails or stalls** — check the Remote Anisette provider in Settings, then finish the 2FA challenge on a trusted device or by SMS. Version 0.1.2 requests explicit opt-in before using Remote Anisette. Review the provider and data sharing in the sign-in sheet or Settings.
- **Apple reports an existing development certificate or pending request** — to reuse the certificate, enter its exported `.p12` file and password in Settings and enable **Use with Apple ID**. If you no longer have its private key, manage the old certificate or request in Xcode or your Apple Developer account before trying again.
- **Vault cannot be opened after moving state** — the vault key is bound to the Mac's hardware UUID. State copied from another Mac cannot be decrypted; start with fresh state.

## Security

Quantloadly is intended for legally obtained IPAs and apps you are authorized to sign. It does not decrypt App Store DRM. Never share Apple ID credentials, pairing records, private keys, provisioning profiles, or signing artifacts. Report vulnerabilities privately through GitHub Security Advisories; see [SECURITY.md](SECURITY.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md). Release and verification details are in [docs/releasing.md](docs/releasing.md).

## Documentation

- [Implementation status](docs/STATUS.md)
- [Release process](docs/releasing.md)
- [Manual verification matrix](docs/manual-tests.md)
- [IPC protocol](docs/ipc.md)
- [Performance and resource budget](docs/perf.md)
- [Protocol profile](docs/protocol-profile.md)
- [Architecture decisions](docs/adr/)
- [Historical design spec](docs/internal/design-spec.md) (Russian, maintainers only)

## License

Copyright © 2026 Quantloadly Contributors. Quantloadly is licensed under the GNU General Public License, version 3 only (`GPL-3.0-only`). See [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
