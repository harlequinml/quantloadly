# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Quantloadly is an iOS sideloader for Apple Silicon Macs (macOS 14+): a SwiftUI app and a login-item helper that drive a local Rust daemon and CLI, `quantloadlyd`.

## Commands

`cargo` may be missing from the shell `PATH`. The `just` recipes set it themselves; before calling `cargo` directly, run:

```sh
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
```

| Task | Command |
| --- | --- |
| Rust format, lint, test | `just fmt`, `just clippy`, `just test-rust` |
| One Rust crate / one test | `cargo test --locked -q -p ql-ipa` / `cargo test --locked -q -p ql-ipa <test_name>` |
| Swift tests | `just test-swift` |
| One Swift test | run `just test-swift` once to build the daemon, then `QUANTLOADLYD_BIN="$PWD/target/debug/quantloadlyd" swift test --package-path macos/Quantloadly --filter <test_name>` |
| Swift lint | `just lint-swift` |
| Debug app | `just build-app` |
| Localization, error-code and license checks | `just check-hygiene` |
| Everything CI-like (slow: also builds the Release app, DMG and PKG) | `just ci` |

- Swift IPC tests need a daemon built with `--features test-rpc`. `just build-rust` and `just build-app` overwrite `target/debug/quantloadlyd` without it.
- The GitHub Actions workflow is disabled, so nothing checks a push or a pull request. Two checks are not part of `just ci`: `cargo check --manifest-path fuzz/Cargo.toml --bins` and `cargo check --locked -p ql-store --features keychain`. `docs/releasing.md` lists the rest. `fuzz/` is a separate workspace with its own `Cargo.lock`.

## Architecture

The GUI (`macos/Quantloadly/Sources`) holds no Apple credentials and opens no database. It sends newline-delimited JSON-RPC over a Unix socket (launchd-activated) and falls back to its own `quantloadlyd serve --stdio` child. The helper (`macos/Quantloadly/DaemonSources`) triggers scheduled refreshes. The daemon owns the SQLite store and the vault, talks to Apple and devices, and signs and installs IPAs.

Rust layers, top to bottom:

- `apps/quantloadlyd`: the daemon and CLI entry point.
- `ql-ipc`: JSON-RPC server. `src/dispatch.rs` routes each method to its handler: `accounts.rs`, `devices.rs`, `jobs.rs`, `preferences.rs` or `refresh.rs`. A handler returns an `Answer`; the router adds the request id. `two_factor.rs` keeps the open verification codes.
- `ql-core`: orchestration. `install.rs` is the sideload pipeline, `streaming.rs` uploads unchanged files while the app is being signed, `refresh.rs` is Auto-Refresh, `signing.rs` and `identity.rs` choose and preserve the signing identity.
- `ql-apple` (GrandSlam login, Developer Services), `ql-anisette`, `ql-device` (usbmuxd, Local Mac), `ql-ipa` (inspection, patching, tweak injection), `ql-sign` (inside-out signing, provisioning), `ql-store` (SQLite, vault).
- `ql-types`: shared domain types, `ErrorCode`, `QlError`, redaction.

On the Swift side, `Sources/IPCClient` is the protocol client, `Sources/Models/AppViewModel*.swift` is the app state split by topic, `Sources/Updates` installs newer releases from GitHub, `Sources/Permissions` tracks what macOS allows, and `Sources/Features` holds the views. In `DaemonSources`, `RefreshReport.swift` decides what a result notification says and `RefreshNotifier.swift` posts it.

Read the relevant document before changing these areas:

- `docs/architecture.md`: update identity rules, Auto-Refresh eligibility, retries and failure statuses.
- `docs/ipc.md`: methods, capabilities, job semantics.
- `docs/adr/`: reasons behind the Apple auth, signing and launchd designs.

## Changes that span several files

- **IPC method or field:** the route in `crates/ql-ipc/src/dispatch.rs` and its handler, the Swift client and models in `Sources/IPCClient`, and `docs/ipc.md`. The GUI can meet an older socket daemon, so new behavior it depends on needs a `supports_*` capability in `daemon.hello`.
- **Error code:** every `ErrorCode` variant in `ql-types` needs an entry in `Sources/IPCClient/QLErrorText.swift`.
- **User-facing Swift string:** add it to `macos/Quantloadly/Resources/Localizable.xcstrings` with a Russian translation.
- **Database schema:** bump `SCHEMA_VERSION` in `crates/ql-store/src/lib.rs` and add a migration. Upgrades back up first, and older daemons refuse newer schemas.
- **Dependency version:** crate versions named in `THIRD_PARTY_LICENSES.md` must match `Cargo.lock`.
- **Xcode project:** edit `macos/Quantloadly/project.yml`; the `.xcodeproj` is generated.
- **Release:** follow `docs/releasing.md`. The version is repeated in `Cargo.toml`, `project.yml`, both lockfiles, the README and other docs.

## Project rules

- `unwrap` and `expect` are denied in production Rust. `unsafe` needs a justification comment and the narrowest possible `#[allow(unsafe_code)]`.
- Swift uses Swift 6 strict concurrency.
- Behavior changes need tests. Tests must not require a physical device, a real Apple ID or network access; those scenarios go in `docs/manual-tests.md`. `crates/ql-core/src/fake_apple.rs` stands in for Developer Services and an iPhone; `apple_id_tests.rs` uses it for whole installations and refreshes. Its hooks in other crates are behind the `test-support` feature, which only dev-dependencies may enable.
- Update `docs/STATUS.md` when behavior or verification changes, and never mark a manual scenario as verified without a recorded configuration.
- The repository documentation and release notes are in English only.
- Commits use Conventional Commits prefixes: `feat:`, `fix:`, `docs:`, `chore:`, with an optional scope such as `feat(ipc):`.
