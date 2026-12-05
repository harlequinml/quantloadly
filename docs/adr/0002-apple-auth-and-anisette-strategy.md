# ADR-0002: Apple Authentication, `claim_for`, and Anisette Strategy

- **Status:** Accepted
- **Date:** 2026-11-29

## Context
Apple changed GrandSlam validation rules multiple times in October 2026 (`-80045` platform/Anisette mismatch, `-80046` Xcode token rejection for Android claims, edge HTML `403` on `Content-Type`), and macOS 27 blocks unentitled processes from native AOSKit/AuthKit Anisette (confirmed empirically in Spike 2 on macOS 27.2.1).

## Decision
1. **Centralized `claim_for(request_class, anisette_origin)`** in `ql-apple`:
   - `Mac` origin claims `Mac` across all request classes.
   - `Android` origin claims `Android` for URL bag / provisioning / login / 2FA, and switches to `Mac` for `com.apple.gs.xcode.auth` and subsequent Developer Services requests.
   - Default `Content-Type` is `text/xml` for plist endpoints (`application/json` for SMS 2FA), avoiding edge `403` rejections.
2. **Hot-updatable `protocol-profile`** (Ed25519-signed, monotonic version rollback protection, hardcoded `*.apple.com` domain allow-list) so header/Content-Type changes can be shipped without waiting for an app release.
3. **`AnisetteProvider` fallback chain (`Auto`):**
   - Probe System (fast-fail on macOS 27+) → Built-in Emulated (if enabled & consented) → Remote Anisette v3 (with failover across configured servers and explicit privacy disclosure before first use).

## Consequences
- Resilient to future Apple header/Content-Type rule changes.
- Works out of the box on macOS 27 without disabling SIP or requiring private entitlements.
