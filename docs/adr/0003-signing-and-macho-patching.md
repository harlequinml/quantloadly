# ADR-0003: Code Signing (`apple-codesign`) and Pure-Rust Mach-O Patching

- **Status:** Accepted (owner approved `apple-codesign 0.29.0` [MPL-2.0] on 2026-11-29)
- **Date:** 2026-11-29

## Current implementation

The Rust signing and patching paths follow the inside-out strategy below. The GUI defaults to ElleKit when selecting a tweak runtime, and the user supplies the runtime file separately. Quantloadly code is now GPL-3.0-only. The [implementation status](../STATUS.md) tracks verification with actual Apple-issued signing material.

## Context
Quantloadly must sign nested iOS bundles (`.dylib`, `.framework`, `.appex`, WatchKit, `.app`) with Apple ID certs, user `.p12` + `.mobileprovision`, and ad-hoc (`CS_ADHOC`), without spawning `/usr/bin/codesign` per binary or linking LGPL code.

## Decision
1. Use unmodified **`apple-codesign 0.29.0`** (`MPL-2.0`) orchestrated strictly **inside-out** by `ql-sign`:
   - Sign `.dylib` → `.framework` → `.appex` / nested WatchKit → main `.app`.
   - Spike 7 confirmed this passes `codesign --verify --deep --strict --verbose=2` with exit code 0.
2. Implement pure-Rust Mach-O inspection and `LC_LOAD_DYLIB` / `@rpath` rewriting in `ql-ipa` using `goblin` (MIT), avoiding external CLI tools.
3. Use **`ElleKit`** (`BSD-3-Clause`) as the default open-source tweak hooking runtime (M4).
4. Authenticate imported `.mobileprovision` envelopes with `cryptographic-message-syntax` and `x509-certificate`: verify the CMS signature and digest over the original TBS bytes, resolve the signer chain through embedded certificates to bundled Apple roots, check certificate validity, require `ExpirationDate`, require the signing certificate in `DeveloperCertificates`, match Team/App ID entitlements, and enforce the target UDID against `ProvisionedDevices`. Real Apple-generated positive vectors remain a release gate.

## Consequences
- No dependency on Xcode or `/usr/bin/codesign` at runtime.
- Clean separation between bundle orchestration (`ql-sign`, MIT) and low-level CMS/CodeDirectory generation (`apple-codesign`, MPL-2.0).
