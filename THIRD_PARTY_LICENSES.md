# Third-Party Licenses

Quantloadly is licensed under GPL-3.0-only. Dependencies retain their respective licenses. The exact versions and dependency sources are recorded in `Cargo.lock`. `cargo deny --locked check` checks licenses and advisories for the Apple Silicon dependency graph.

## Mozilla Public License 2.0 (MPL-2.0) Components

Locally built Rust binaries include unmodified source code from the following crates under the Mozilla Public License 2.0. Their corresponding source archives are available directly from crates.io:

| Component | License | Source |
|---|---|---|
| `apple-bundles 0.21.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/apple-bundles/apple-bundles-0.21.0.crate), [MPL 2.0 text](https://www.mozilla.org/MPL/2.0/) |
| `apple-codesign 0.29.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/apple-codesign/apple-codesign-0.29.0.crate) |
| `apple-flat-package 0.20.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/apple-flat-package/apple-flat-package-0.20.0.crate) |
| `apple-xar 0.20.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/apple-xar/apple-xar-0.20.0.crate) |
| `cpio-archive 0.10.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/cpio-archive/cpio-archive-0.10.0.crate) |
| `cryptographic-message-syntax 0.27.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/cryptographic-message-syntax/cryptographic-message-syntax-0.27.0.crate) |
| `option-ext 0.2.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/option-ext/option-ext-0.2.0.crate) |
| `x509-certificate 0.24.0` | MPL-2.0 | [Corresponding source archive](https://static.crates.io/crates/x509-certificate/x509-certificate-0.24.0.crate) |

## Selected Cryptographic, Device, Compression & Database Crates

| Component | License | Notes / Source |
|---|---|---|
| `idevice 0.1.68` | MIT | [Corresponding source archive](https://static.crates.io/crates/idevice/idevice-0.1.68.crate) |
| `rcgen 0.14.12` | MIT OR Apache-2.0 | Used at runtime in `ql-apple` for Developer Services CSR generation |
| `ring 0.17.14` | Apache-2.0 AND ISC (OpenSSL-derived parts) | Binary redistribution notice: includes software developed by the OpenSSL Project and BoringSSL contributors |
| `rustls-webpki 0.103.17` | ISC | Binary redistribution notice: Copyright (c) Brian Smith / webpki contributors |
| `curve25519-dalek 4.1.3` | BSD-3-Clause | Binary redistribution notice: Copyright (c) Isis Lovecruft, Henry de Valence |
| `ed25519-dalek 2.2.0` | BSD-3-Clause | Binary redistribution notice: Copyright (c) Isis Lovecruft, Henry de Valence |
| `bzip2-sys 0.1.13+1.0.8` | MIT / Apache-2.0 + bzip2-1.0.6 | Binary redistribution notice: includes `bzip2` by Julian Seward (`bzip2-1.0.6` notice applies to statically linked compression code) |
| `xz2 0.1.7` | MIT / Apache-2.0 (+ 0BSD / Public Domain liblzma) | Links XZ Utils / liblzma compression routines |
| `zstd-sys 2.2.0+zstd.1.6.0` | MIT / Apache-2.0 / BSD-3-Clause | Binary redistribution notice: includes Zstandard (`zstd`), Copyright (c) Meta Platforms, Inc. and affiliates |
| `libsqlite3-sys 0.39.1` | MIT (+ SQLite Public Domain) | Bundled SQLite 3 database engine (`Cargo.lock`) |

The build embeds this document and the Quantloadly GPLv3 `LICENSE` in the app bundle. Full transitive dependency details are recorded in the [pinned dependency graph](https://github.com/harlequinml/quantloadly/blob/main/Cargo.lock).

The optional tweak runtime is supplied separately by the user. Third-party IPA files, tweak binaries, Apple authentication libraries and signing credentials are outside the distributed bundle.

## Packaged notices

The release script runs [third-party-notices.py](scripts/third-party-notices.py) on the locked arm64 dependency graph. The app includes the resulting inventory, source links and available top-level license and notice files in `Contents/Resources/ThirdPartyNotices.txt`. Review dependencies with nested or missing license texts separately.
