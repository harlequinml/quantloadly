# M0 Research Spikes Report

This report records historical research. See [implementation status](STATUS.md) for the code and integrations currently shipped.

**Date:** 2026-11-29  
**Host Environment:** Apple M5 (`arm64`), macOS 27.2.1 (Build `26B131`), Xcode 27.2 (`27B52`), Swift 6.4.2, Rust 1.100.1 (Edition 2024), `cargo-deny 0.22.2`, `swiftlint 0.65.1`, `xcodegen 2.48.0`.  
**Important Caveat:** System Integrity Protection (SIP) is **disabled** on the development host (`csrutil status: disabled`). All security-sensitive macOS 27 checks (Spikes 2, 5, 6) are explicitly annotated with this caveat and paired with `[HUMAN]` verification steps in `docs/manual-tests.md` for SIP-enabled machines.

---

## Summary Verdicts

| Spike | Area | Verdict | Key Finding |
|---|---|---|---|
| **1** | Dependencies & Licensing | **CHANGE-PLAN** | `isideload 0.5.2` pulls `apple-codesign-quick` (**LGPL-2.1-or-later** → NO-GO). `Dadoum/android-loader` is **unlicensed** and `adi-core` (`os-findmy-e`) is **GPL-2.0**. `idevice 0.1.68` is 100% permissive (MIT). `apple-codesign 0.29.0` is **MPL-2.0** (weak file-level copyleft, compatible with MIT binaries). |
| **2** | Anisette on macOS 26/27 | **CHANGE-PLAN** | Empirically confirmed on macOS 27.2.1: unentitled `AOSKit` fails (`-45070`, empty dict) and `AuthKit` fails (`NSCocoaErrorDomain 4099`). All 4 tested public remote Anisette v3 servers return HTTP 200 in `0.37s–0.88s`. Built-in emulated Anisette requires a clean-room MIT ARM64 ELF loader (due to Spike 1 license findings). |
| **3** | Apple Login Protocol (Nov 2026) | **GO** | Verified live on fictitious Apple ID: `gsa.apple.com` accepts `Content-Type: text/xml` & `text/x-xml-plist` (HTTP 200) and rejects `application/x-xml-plist` (HTTP 403 HTML). `gsd.apple.com` is the Android URL-bag host and rejects mismatched Mac headers with HTTP 403 HTML. Confirms need for `claim_for` + Ed25519 hot-updatable `protocol-profile`. |
| **4** | Device Layer (`idevice`) | **GO** | `idevice 0.1.68` (MIT) compiles cleanly on `aarch64-apple-darwin` with `ring` (zero OpenSSL / `libimobiledevice`), passes permissive license audit, and connects to `/var/run/usbmuxd` live. Pin to `0.1.68` (or `master` rev with CA cert lifetime fix #150) in M1. |
| **5** | `launchd` / `SMAppService` / LNP | **GO** | `SMAppService.agent(plistName:)` registers cleanly on macOS 27.2.1 (ad-hoc, SIP disabled). A three-tier fallback was proposed during this spike. Current builds use `SMAppService` and child stdio. `/var/run/usbmuxd` delegates Wi-Fi traffic to root `usbmuxd`; `NSLocalNetworkUsageDescription` included. |
| **6** | Local Apple Silicon Mac Target | **GO** | `dlopen("/usr/lib/libMobileGestalt.dylib")` + `MGCopyAnswer("UniqueDeviceID")` succeeds on Apple M5 / macOS 27.2.1 (25-char dashed UDID format). `/Applications/<App>.app/Wrapper/` strategy verified against Impactor's `install_app_mac`; SIP-enabled check queued in `docs/manual-tests.md`. |
| **7** | Signing & Mach-O Patching | **GO** | Unmodified `apple-codesign 0.29.0` (MPL-2.0) passes `codesign --verify --deep --strict` on nested `.dylib` + `.appex` + `.app` bundles when orchestrated **inside-out**. The current tweak pipeline accepts a runtime supplied by the user. |
| **8** | IPC Prototype (Swift 6 ↔ Rust) | **GO** | End-to-end Swift 6 (`QuantloadlyIPC`) ↔ Rust (`quantloadlyd`) passes all tests: Unix socket (`0600` + `getpeereid`), `--stdio` fallback, streaming `job.progress` + `job.cancel`, reconnect after restart, and idle-timeout clean exit (`0 MB` idle). |

---

## Detailed Findings

### Spike 1 — Dependency & License Audit
- **`idevice` (`jkcoxson/idevice`):** `0.1.68` on crates.io (MIT, 2026-09-15); `master` HEAD `c8fff6d7` (2026-11-22) includes `#150` fixing CA certificate lifetime calculation. Audited transitive tree with `cargo deny list` using `default-features = false, features = ["ring", "usbmuxd", "installation_proxy", "afc", "misagent", "house_arrest", "syslog_relay", "heartbeat", "pair"]`: 100% permissive (`MIT`, `Apache-2.0`, `BSD-*`, `ISC`, `Zlib`, `Unicode-3.0`, `r-efi` triple-licensed `MIT OR Apache-2.0 OR LGPL-2.1-or-later`).
- **`isideload` (`nab138/isideload`):** `0.5.2` (MIT, 2026-10-28). **Rejected as direct dependency:** pulls `apple-codesign-quick 0.1.0` (`LGPL-2.1-or-later`), creating static-linking copyleft obligations, and hardcodes `Content-Type: text/x-xml-plist`.
- **`claration/impactor` (`v2.7.3`, 2026-11-17):** `plume-apple-platform-rs` no longer exists; Impactor vendors `3rdparty/apple-codesign-0.29.0` (`MPL-2.0`). `plume_core` is `MPL-2.0`. `plume_gestalt` (`MIT`) is a minimal `libMobileGestalt` wrapper.
- **`apple-codesign` (`0.29.0`, `indygreg/apple-platform-rs`):** `MPL-2.0`. Weak file-level copyleft, compatible with MIT Rust binaries when used unmodified as a crate. Flagged for explicit owner sign-off in `docs/STATUS.md` and `docs/adr/0001-rust-dependencies-and-licensing.md`.
- **`omnisette` ecosystem:** `SideStore/apple-private-apis`, `impactor/3rdparty/omnisette`, and `jbisfun/omnisette` are `MPL-2.0`. However, `Dadoum/android-loader` (`bigger_pages` branch) has **no license file and no `license` field in `Cargo.toml`**, and `jbisfun/omnisette` depends on `sacca97/os-findmy-e` (`GPL-2.0`). Neither can be used in an MIT project.
- **`ElleKit` (`tealbathingsuit/ellekit`):** `BSD-3-Clause` (MIT-compatible).
- **Non-FOSS check:** Zero `corecrypto` headers or proprietary Apple binaries in any selected dependency.

### Spike 2 — Anisette on macOS 26 & 27
- **Native probe (`macOS 27.2.1`, Build `26B131`, ad-hoc signed, unentitled, SIP disabled):**
  - `AOSUtilities.retrieveOTPHeadersForDSID("-2")` → logged `AOSKit WARN: A: Info request failed: -45070` and returned empty dictionary (`count: 0`).
  - `AKAnisetteProvisioningController.anisetteDataWithError:` → failed with `NSCocoaErrorDomain 4099` (*Couldn't communicate with a helper application*).
  - **Conclusion:** Native System Anisette is non-functional for unentitled apps on macOS 27 even with SIP disabled. `Auto` mode must detect failure immediately and fall back.
- **Public Remote Anisette v3 servers (live probe 2026-11-29):**
  - `https://new.ani.sidestore.io/v3/client_info` → `HTTP 200` (`0.37s`, Mac client-info)
  - `https://mac-ani.jkcoxson.com/v3/client_info` → `HTTP 200` (`0.88s`, Mac client-info)
  - `https://ani.iloader.app/v3/client_info` → `HTTP 200` (`0.74s`, Mac client-info)
  - `https://ani.sidestore.io/v3/client_info` → `HTTP 200` (`0.76s`, Mac client-info)

### Spike 3 — Current Apple Login Protocol (Fictitious Apple ID)
Single-shot probes against Apple using `quantloadly.m0.probe.invalid@example.invalid`:
1. `GET https://gsa.apple.com/grandslam/GsService2/lookup`:
   - Mac `X-Mme-Client-Info` → `HTTP 200`, 123 URLs (`gsService = https://gsa.apple.com/grandslam/GsService2`, `validateCode = https://gsa.apple.com/grandslam/GsService2/validate`).
   - Android `X-Mme-Client-Info` → `HTTP 200`, 12 URLs (`gsService = https://gsd.apple.com/grandslam/GsService2`).
2. `POST https://gsa.apple.com/grandslam/GsService2` (`init` SRP, Mac claim):
   - `Content-Type: text/xml` → `HTTP 200` (`ec=-80009, MID is invalid` — accepted by edge & parsed by GSA).
   - `Content-Type: text/x-xml-plist` → `HTTP 200` (`ec=-80009`).
   - `Content-Type: application/x-xml-plist` → `HTTP 403` (`text/html`, rejected by edge).
3. `POST https://gsd.apple.com/grandslam/GsService2` (with Mac claim):
   - All 3 Content-Types returned `HTTP 403` (`text/html`), confirming host/claim coupling.

### Spike 4 — Device Layer (`idevice`)
- `idevice 0.1.68` compiled cleanly on `aarch64-apple-darwin` with `ring` TLS backend and connected to `/var/run/usbmuxd` (`get_devices()` succeeded, `count=0`).
- Event-driven `UsbmuxdConnection::listen()`, `LockdownClient`, `InstallationProxyClient`, `AfcClient`, `MisagentClient`, `HouseArrestClient`, and `SyslogRelayClient` are all available behind clean feature flags.

### Spike 5 — `launchd` / `SMAppService` / LNP
- `SMAppService.agent(plistName:)` on macOS 27.2.1 (ad-hoc signed `.app`, SIP disabled): transitioned `.notFound (3)` → `register()` → `.enabled (1)` → `unregister()` → `.notRegistered (0)`.
- `PRIO_DARWIN_BG` (`setpriority(PRIO_DARWIN_BG, 0, 1)`), `ProcessType = Background`, `LowPriorityIO = true`, `RunAtLoad = false`, `KeepAlive = false`, and `Sockets` (`0600`) are wired into `quantloadlyd` and `com.quantloadly.app.agent.plist`.
- Wi-Fi device communication routes through `/var/run/usbmuxd` (owned by root `usbmuxd`), delegating network discovery to the system process. Current XcodeGen configuration declares `NSLocalNetworkUsageDescription`.

### Spike 6 — Local Mac (Apple Silicon) Target
- `dlopen("/usr/lib/libMobileGestalt.dylib", RTLD_LAZY)` + `MGCopyAnswer("UniqueDeviceID")` succeeded on Apple M5 / macOS 27.2.1 (25-char dashed UDID format; value redacted).
- `/Applications/<App>.app/Wrapper/<App>.app` + `WrappedBundle` symlink design is isolated to `ql-device` for M7.

### Spike 7 — Signing & Mach-O Patching
- `apple-codesign 0.29.0` (unmodified crates.io) failed `codesign --verify --deep --strict` when invoked only on the top-level flat iOS `.app` bundle (nested `.appex` was not sealed first), and **passed `codesign --verify --deep --strict --verbose=2` (`valid on disk`, `satisfies its Designated Requirement`)** when `ql-sign` signs strictly **inside-out** (`.dylib` → `.framework` → `.appex` → `.app`).

### Spike 8 — IPC Prototype (Swift 6 ↔ Rust)
- Implemented in `crates/ql-ipc`, `apps/quantloadlyd`, and `macos/Quantloadly/Sources/IPCClient`.
- Verified end-to-end via `swift test` and `cargo test`: Unix socket (`0600`, `<= 104` bytes path guard, `getpeereid` UID check), `--stdio` fallback, streaming `job.progress` notifications, `job.cancel`, automatic reconnect after daemon restart, and idle-timeout clean exit (`0 MB` idle).
