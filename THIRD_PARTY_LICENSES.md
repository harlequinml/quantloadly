# Third-Party Licenses

Quantloadly is licensed under GPL-3.0-only. Dependencies retain their respective licenses. The exact versions and dependency sources are recorded in `Cargo.lock`. `cargo deny --locked check` checks licenses and advisories for the Apple Silicon dependency graph.

| Component | License | Source |
|---|---|---|
| `apple-codesign 0.29.0` | Mozilla Public License 2.0 | [Corresponding source archive](https://static.crates.io/crates/apple-codesign/apple-codesign-0.29.0.crate), [MPL 2.0 text](https://www.mozilla.org/MPL/2.0/) |
| `cryptographic-message-syntax 0.27.0` | Mozilla Public License 2.0 | [Corresponding source archive](https://static.crates.io/crates/cryptographic-message-syntax/cryptographic-message-syntax-0.27.0.crate) |
| `x509-certificate 0.24.0` | Mozilla Public License 2.0 | [Corresponding source archive](https://static.crates.io/crates/x509-certificate/x509-certificate-0.24.0.crate) |
| `idevice 0.1.68` | MIT | [Corresponding source archive](https://static.crates.io/crates/idevice/idevice-0.1.68.crate) |
| `bzip2`, `xz2`, `zstd` and their native libraries | Recorded in upstream source packages | [Pinned dependency graph](https://github.com/harlequinml/quantloadly/blob/main/Cargo.lock) |

Locally built Rust binaries include unmodified `apple-codesign`, `cryptographic-message-syntax` and `x509-certificate` code under the MPL 2.0. Their corresponding source is available from the archives above. The build embeds this document and the Quantloadly GPLv3 license in the app bundle. `rcgen` is a development-only test dependency.

The optional tweak runtime is supplied separately by the user. Third-party IPA files, tweak binaries, Apple authentication libraries and signing credentials are outside the distributed bundle.
