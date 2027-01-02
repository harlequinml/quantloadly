# Contributing to Quantloadly

[Documentation index](docs/README.md) · [Implementation status](docs/STATUS.md)

## Prerequisites

- Apple Silicon Mac (arm64), macOS 14 or later.
- Xcode 16.4+ with Swift 6 and the macOS SDK, XcodeGen 2.49.0, SwiftLint 0.65.1.
- Rust 1.89+ (releases use 1.100.1), `cargo-deny` 0.22.2.
- `just` 1.59+, Python 3, and the Rust `aarch64-apple-darwin` target.

The [GitHub Actions workflow](.github/workflows/ci.yml) is disabled. It still lists the tool versions, download sources, and checksums.

## Build and test

```sh
git clone https://github.com/harlequinml/quantloadly.git
cd quantloadly
just build-app
open macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app
```

Run `just ci` for formatting, lints, tests, build and installer smoke checks, and repository hygiene. Run `just release-local` to build the arm64 Release app, DMG, and PKG. The artifacts are under `macos/Quantloadly/build/Build/Products/Release/` and `build/`. Use `just --list` to see individual recipes. See the [release process](docs/releasing.md) for packaging and artifact details.

## Code conventions

**Rust**

- Edition 2024; workspace lints live in the root `Cargo.toml`.
- `cargo clippy --workspace --all-targets -- -D warnings` must pass.
- `clippy::unwrap_used` and `clippy::expect_used` are denied in production code; return `Result` or handle explicitly.
- No `unsafe` without a written justification in a comment and, where possible, an `#[allow(unsafe_code)]` scoped to the smallest block.

**Swift**

- Swift 6 strict concurrency; the app targets macOS 14+.
- `swiftlint lint --strict --config .swiftlint.yml` must pass.
- XcodeGen generates the Xcode project; edit `macos/Quantloadly/project.yml`, never the generated `.xcodeproj`.

**Tests**

- Behavior changes require tests. Rust tests live alongside the crates; Swift IPC tests run through `just test-swift`.
- Tests must be deterministic and must not require a physical device, a real Apple ID, or network access; device and Apple-service scenarios are covered by the manual verification matrix in [docs/manual-tests.md](docs/manual-tests.md).

**Documentation**

- Update [implementation status](docs/STATUS.md) when behavior or verification changes. Record the tested configuration when marking a manual scenario as verified.
- Keep the [localized README files](docs/i18n/) aligned with the English [README](README.md) when changing the overview, quick start, release, or verification information. Keep interface labels in English so readers can find them in the app.

## What not to commit

- Secrets: Apple ID credentials, P12 keys, pairing records, signing identities.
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
3. If your change affects packaging, review the Release app and the DMG/PKG smoke-test results from `just ci`.
4. Open a PR using the pull request template; link the related issue.
5. Update documentation ([docs/STATUS.md](docs/STATUS.md), README, changelog) when behavior or verification state changes.

## Security issues

Do **not** open a public issue for security vulnerabilities. Report privately through [GitHub Security Advisories](https://github.com/harlequinml/quantloadly/security/advisories/new). See [SECURITY.md](SECURITY.md).
