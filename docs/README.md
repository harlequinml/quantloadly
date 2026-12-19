# Quantloadly documentation

[Project overview and downloads](../README.md) · [Changelog](../CHANGELOG.md)

| If you want to… | Read |
| --- | --- |
| Install, sign, export, refresh, or troubleshoot an app | [User guide](usage.md) · [Русский](usage.ru.md) |
| See what is implemented and what has been tested | [Implementation status](STATUS.md) |
| Review the 1.2.0 changes | [Design](design/macos.md) · [Auto-Refresh](auto-refresh-2026-12-20.md) · [Performance](performance-2026-12-20.md) · [Memory and energy](resources-2026-12-20.md) |
| Review the 1.1.0 audit by priority | [Итоговый отчёт, по-русски](AUDIT_FINAL_1.1.0.ru.md) |
| Verify a physical device, Apple account, or clean Mac | [Manual verification matrix](manual-tests.md) |
| Build from source or contribute | [Contributor guide](../CONTRIBUTING.md) |
| Understand the trust model or report a vulnerability | [Security policy](../SECURITY.md) |
| Package or publish a release | [Release process](releasing.md) · [Release notes for 1.2.0](release-notes/v1.2.0.md) |
| Understand processes, data and Auto-Refresh | [Architecture](architecture.md) |
| Integrate with the daemon | [IPC reference](ipc.md) · [Apple protocol profile](protocol-profile.md) |

## Code map

| Path | Responsibility |
| --- | --- |
| [`macos/Quantloadly/`](../macos/Quantloadly/) | SwiftUI app, IPC client, and background scheduling helper |
| [`apps/quantloadlyd/`](../apps/quantloadlyd/) | Rust daemon and CLI entry points |
| [`ql-core`](../crates/ql-core/) · [`ql-types`](../crates/ql-types/) | Job orchestration, install and refresh flows, and shared data types |
| [`ql-ipa`](../crates/ql-ipa/) · [`ql-sign`](../crates/ql-sign/) | IPA inspection and patching, provisioning checks, and nested signing |
| [`ql-device`](../crates/ql-device/) | Device discovery, transport, and installation |
| [`ql-apple`](../crates/ql-apple/) · [`ql-anisette`](../crates/ql-anisette/) | Apple authentication and provisioning, protocol profiles, and Remote Anisette |
| [`ql-ipc`](../crates/ql-ipc/) · [`ql-store`](../crates/ql-store/) | Local JSON-RPC transport, SQLite state, and encrypted vault |

## Architecture decisions

These records describe the original design choices. Each record notes how its decision relates to the current implementation.

- [ADR 0001 · Rust dependencies and licensing](adr/0001-rust-dependencies-and-licensing.md)
- [ADR 0002 · Apple authentication and Anisette](adr/0002-apple-auth-and-anisette-strategy.md)
- [ADR 0003 · Code signing and Mach-O patching](adr/0003-signing-and-macho-patching.md)
- [ADR 0004 · IPC and background lifecycle](adr/0004-ipc-and-launchd-lifecycle.md)

## README translations

[English](../README.md) · [中文](i18n/README.zh-CN.md) · [繁體](i18n/README.zh-TW.md) · [日本語](i18n/README.ja.md) · [한국어](i18n/README.ko.md) · [Deutsch](i18n/README.de.md) · [Français](i18n/README.fr.md) · [Polski](i18n/README.pl.md) · [Português](i18n/README.pt-BR.md) · [Українська](i18n/README.uk.md) · [Русский](i18n/README.ru.md)

The root README is the English source for the translated project overviews. Keep release details, the quick start, and verification statements in sync when editing it. A [Russian user guide](usage.ru.md) covers installation and recovery. The macOS interface is available in Russian.
