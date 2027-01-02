# ADR-0004: IPC Protocol and `launchd` Background Lifecycle

- **Status:** Accepted
- **Date:** 2026-11-29

## Current implementation

The socket-activated Rust daemon and the Swift Auto-Refresh helper are separate launch agents. The Rust daemon can exit when idle. The helper schedules background checks while enabled. The current [IPC reference](../ipc.md) describes path limits, permissions, and transport fallback. Signed login and restart behavior remains in the [manual verification matrix](../manual-tests.md).

Since 1.2.3 point 2 of the decision no longer sets the priority of the socket agent:

- The socket agent runs as `ProcessType = Standard` without `LowPriorityIO`, because it carries out installations that a person is waiting for. With a synthetic 296 MiB IPA, an ad-hoc export took 2.5 s at normal or utility priority and 10.5 to 12.2 s at background priority.
- The helper stays `Background`. A scheduled `quantloadlyd refresh` sets `PRIO_DARWIN_BG` for itself. `refresh --force` does not, unless `--background-qos true` is given.
- `ExitTimeOut` is 20 seconds. On `SIGTERM` the daemon cancels its jobs and waits up to 15 seconds for them to record a result.

macOS keeps the launchd settings that a service had when it was registered. `SMAppService.h` asks to register a service again after its plist or executable changes. Version 1.2.3 did not do this, so an app updated in place kept the old priority. Since 1.2.4:

- The app records its version and location for each service that it registers. If the record differs, it unregisters the service and registers it again. If macOS refuses, it installs the per-user plist. A renewal that was cut short is finished at the next launch.
- Unregistering stops the service. The socket agent is renewed before the GUI connects to it, unless a saved job may still run in its daemon. For the rest of that session the GUI uses its stdio child, because launchd creates a new socket. The helper is renewed after its refresh has ended.
- Services that the user removed in Settings or turned off in System Settings stay off. A copy of the app on a read-only volume, such as the disk image, does not renew services.

Since 1.2.10 the GUI accepts root as the peer of the socket. `getpeereid` names the process that created a listening socket, which is launchd. Earlier versions expected the user and always used the stdio child. The GUI also gives the service copies of the chosen files, see [Permissions](../architecture.md#permissions).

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
