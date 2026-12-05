# Contributing to Quantloadly

Thanks for your interest in contributing. This document covers how to build, test, and submit changes.

## Prerequisites

- Apple Silicon Mac (arm64), macOS 14 or later.
- Xcode 16.4+ with the macOS SDK, XcodeGen 2.49.0, SwiftLint 0.65.1.
- Rust 1.89+ (CI pins 1.100.1), `cargo-deny` 0.22.2.
- `just` 1.59+.

## Build and test

```sh
just ci               # full pipeline: fmt, clippy, Rust tests, deny, Swift tests, SwiftLint, Debug + Release app/DMG/PKG build, hygiene check
just release-local    # Release app + DMG + PKG with bundle assertions
```

Individual targets: `just fmt-check`, `just clippy`, `just test-rust`, `just test-swift`, `just lint-swift`, `just build-app`, `just deny`, `just check-hygiene`. See [docs/releasing.md](docs/releasing.md) for how release artifacts are produced.

## Code conventions

**Rust**

- Edition 2024; workspace lints live in the root `Cargo.toml`.
- `cargo clippy --workspace --all-targets -- -D warnings` must pass.
- `clippy::unwrap_used` and `clippy::expect_used` are denied in production code; return `Result` or handle explicitly.
- No `unsafe` without a written justification in a comment and, where possible, an `#[allow(unsafe_code)]` scoped to the smallest block.

**Swift**

- Swift 6 strict concurrency; the app targets macOS 14+.
- `swiftlint lint --config .swiftlint.yml` must pass.
- XcodeGen generates the Xcode project; edit `macos/Quantloadly/project.yml`, never the generated `.xcodeproj`.

**Tests**

- Behavior changes require tests. Rust tests live alongside the crates; Swift IPC tests run through `just test-swift`.
- Tests must be deterministic and must not require a physical device, a real Apple ID, or network access; device and Apple-service scenarios are covered by the manual verification matrix in [docs/manual-tests.md](docs/manual-tests.md).

**Status accuracy**

- When you implement or change something with a verification-pending state, update [docs/STATUS.md](docs/STATUS.md) so the implemented/pending split stays honest. Do not claim verification that has not happened.

## What not to commit

- Secrets: Apple ID credentials, P12 keys, pairing records, notarytool profiles, signing identities.
- IPA files, `.mobileprovision` profiles, or any user-identifiable device data (UDIDs, logs containing them).
- Generated build products (`target/`, `macos/Quantloadly/build/`, `macos/Quantloadly/.build/`, the generated `.xcodeproj`).

Redact device identifiers and account details from any logs you paste into issues or PRs.

## Commit style

Use Conventional Commits-style prefixes:

- `feat:` new user-visible capability
- `fix:` bug fix
- `docs:` documentation only
- `chore:` tooling, CI, dependencies, formatting

Example: `feat(ipc): bound job queue depth to 8`

## Pull requests

1. Fork (or branch), keep the change focused.
2. Run `just ci` locally and ensure it passes.
3. If your change affects packaging, also run `just release-local` and confirm the DMG/PKG build.
4. Open a PR using the pull request template; link the related issue.
5. Update documentation ([docs/STATUS.md](docs/STATUS.md), README, changelog) when behavior or verification state changes.

## Security issues

Do **not** open a public issue for security vulnerabilities. Report privately through [GitHub Security Advisories](https://github.com/harlequinml/quantloadly/security/advisories/new). See [SECURITY.md](SECURITY.md).

## Note on internal documents

[docs/internal/design-spec.md](docs/internal/design-spec.md) is a historical Russian design specification kept for maintainers. It is not user documentation and not an instruction to contributors or agents; current behavior is defined by the source, tests, and [docs/STATUS.md](docs/STATUS.md).
