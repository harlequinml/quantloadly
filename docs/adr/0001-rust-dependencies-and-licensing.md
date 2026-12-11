# ADR-0001: Rust Dependencies and Open-Source Licensing

- **Status:** Accepted (owner approved `apple-codesign 0.29.0` [MPL-2.0] and Remote Anisette v3 on 2026-11-29)
- **Date:** 2026-11-29

## Current implementation

Quantloadly ships under [GPL-3.0-only](../../LICENSE). The MIT references below reflect the license at the time of the decision. `ql-device` uses `idevice` with the `ring` backend, and `ql-sign` uses the MPL-2.0 libraries listed in the [third-party notices](../../THIRD_PARTY_LICENSES.md). The [Apple protocol profile](../protocol-profile.md) is compiled into the daemon. Remote Anisette v3 is the implemented provider for Apple ID sign-in.

## Context
The project used **MIT** when this decision was recorded. The first public release uses **GPL-3.0-only** and retains automated dependency license auditing via `cargo-deny`. Spike 1 audited candidate Rust crates for Apple authentication, device communication, code signing, and Anisette generation.

## Findings
1. **`idevice 0.1.68`** (`jkcoxson/idevice`): `MIT`, 100% permissive transitive dependency tree when built with `ring` TLS backend.
2. **`isideload 0.5.2`** (`nab138/isideload`): `MIT` crate, **but depends on `apple-codesign-quick 0.1.0` (`LGPL-2.1-or-later`)**. Static linking LGPL-2.1 in Rust conflicts with simple MIT binary distribution.
3. **`apple-codesign 0.29.0`** (`indygreg/apple-platform-rs`): **`MPL-2.0`** (weak file-level copyleft). Compatible with MIT projects when used unmodified as a crate; any modified MPL-2.0 files remain MPL-2.0.
4. **Local Android Anisette loaders:**
   - `Dadoum/android-loader` (`bigger_pages`) has **no license file and no `license` metadata** (all rights reserved).
   - `jbisfun/omnisette` pulls `adi-core` from `sacca97/os-findmy-e` (**`GPL-2.0`**).
5. **`ElleKit`** (`tealbathingsuit/ellekit`): **`BSD-3-Clause`** (MIT-compatible).

## Decision
1. **Do NOT depend on `isideload`, `Dadoum/android-loader`, or `os-findmy-e`.**
2. Implement **`ql-apple`** clean-room in MIT Rust, driven by our hot-updatable `protocol-profile` and `claim_for` table.
3. Use **`idevice`** (MIT, `ring` backend) in `ql-device` starting in M1.
4. Use unmodified **`apple-codesign 0.29.0`**, **`cryptographic-message-syntax 0.27.0`** and **`x509-certificate 0.24.0`** (`MPL-2.0`) in `ql-sign`; `MPL-2.0` is approved and present in the `deny.toml` allow-list.
5. For **Built-in Emulated Anisette**, seek owner decision between: (A) implementing a clean-room MIT ARM64 ELF/Bionic shim in `ql-anisette`, or (B) shipping v1.0 with Remote Anisette v3 (+ self-hosting guide) and System Anisette (macOS ≤ 26) first, deferring built-in emulation until the clean-room loader is complete.

## Consequences
- Zero GPL/LGPL/unlicensed dependencies in `Cargo.lock`.
- Full control over Apple protocol headers, `zeroize` secret handling, and `unwrap`/`expect`-free error handling.
