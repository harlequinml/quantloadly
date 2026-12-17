# ADR-0004: IPC Protocol and `launchd` Background Lifecycle

- **Status:** Accepted
- **Date:** 2026-11-29

## Current implementation

The socket-activated Rust daemon and the Swift Auto-Refresh helper are separate launch agents. The Rust daemon can exit when idle. The helper schedules background checks while enabled. The current [IPC reference](../ipc.md) describes path limits, permissions, and transport fallback. Signed login and restart behavior remains in the [manual verification matrix](../manual-tests.md).

## Context
`Quantloadly.app` (Swift 6 + SwiftUI) and `quantloadlyd` (Rust) must communicate without UniFFI Swift 6 concurrency conflicts, avoid dual SQLite ownership, and consume **0 MB RAM / 0% CPU** when idle.

## Decision
1. **NDJSON JSON-RPC 2.0 (`protocol: 1`)** over:
   - Primary: `launchd`-activated Unix domain socket (`launch_activate_socket`, `0600` permissions, path `<= 103` bytes (`104`-byte `sun_path` minus NUL), `getpeereid` UID verification).
   - Fallback: `quantloadlyd serve --stdio` spawned by the GUI when no LaunchAgent is registered.
2. **Zero-idle daemon lifecycle:** `ProcessType = Background`, `LowPriorityIO = true`, `RunAtLoad = false`, `KeepAlive = false`, `PRIO_DARWIN_BG` for background refresh work on Apple Silicon E-cores, and automatic clean exit after idle timeout (default 60s).
3. **3-tier LaunchAgent registration:** `SMAppService.agent(plistName:)` (Developer ID builds) → `~/Library/LaunchAgents` + `launchctl bootstrap` → GUI `--stdio` child process.

## Consequences
- Verified in Spike 8: Swift 6 strict concurrency compiles cleanly with zero `@MainActor` blocking, sub-millisecond local IPC latency, clean cancellation, and `0 MB` idle footprint.
