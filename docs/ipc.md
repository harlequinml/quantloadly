# Quantloadly IPC protocol 1

The daemon exchanges UTF-8 newline-delimited JSON-RPC 2.0. Requests are bounded to 1 MiB. Clients call `daemon.hello` and compare `protocol` before issuing product requests. An omitted request ID identifies a notification, which the daemon ignores. An explicit null ID remains distinct.

- **Child process.** The GUI can own a `quantloadlyd serve --stdio` child. Closing the connection ends the notification stream.
- **Direct binding.** `quantloadlyd serve --socket <path>` binds a Unix-domain socket inside a user-private directory. Its path must fit in 103 bytes. The GUI checks its conventional application support socket location and falls back to a child.
- **LaunchAgent.** The bundled plist declares `SecureSocketWithKey` and the daemon adopts the launchd file descriptor. On startup it publishes a stable `~/Library/Application Support/Quantloadly/run/d.sock` symlink to the generated path inside a private `0700` directory, and removes only that symlink on shutdown. The GUI prefers this path and falls back to stdio if it is absent or unreachable.
- **Socket checks.** A directly bound socket has mode `0600`. Both sides check the peer's effective UID. The Rust socket daemon exits after the idle interval when it has no connected clients or active jobs. The Swift scheduling helper has a separate lifecycle.

## Implemented methods

| Area | Methods |
|---|---|
| Daemon | `daemon.hello`, `daemon.ping` |
| Devices | `devices.list`, `devices.apps.list`, `devices.pairing.export`, `devices.pairing.inject`, `device.syslog.start`, `device.syslog.stop` |
| Accounts | `accounts.list`, `accounts.add`, `accounts.remove`, `accounts.login`, `accounts.requestSms2fa`, `accounts.submit2fa`, `accounts.cancel2fa` |
| IPA and jobs | `ipa.inspect`, `job.start`, `job.cancel`, `spike.streamDemo` |
| Managed apps | `apps.list`, `apps.setAutoRefresh`, `apps.remove`, `refresh.now` |
| Settings | `settings.get`, `settings.set`, `anisette.status`, `anisette.checkServer`, `anisette.reset`, `profile.status` |

Job notifications include `job_id`, `stage`, `percent`, `message`, and `terminal`. The bounded output queue drops intermediate updates when full. A running connection makes a bounded attempt to deliver the single terminal event. Application errors carry `code`, `raw_code`, `message`, and `retryable` in the error data. Corrupt or incompatible persisted settings return `CONFIG_INVALID` instead of being replaced with defaults. Pairing injection and syslog streaming have backend endpoints. Their GUI controls remain pending.
