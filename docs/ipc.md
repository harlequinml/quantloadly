# Quantloadly IPC protocol 1

The daemon exchanges UTF-8 newline-delimited JSON-RPC 2.0. Requests are bounded to 1 MiB. Clients call `daemon.hello` and compare `protocol` before issuing product requests. The server advertises job recovery with `supports_job_status`. The daemon advertises server lists for all Anisette modes with `supports_anisette_server_lists`. The GUI uses its bundled daemon if an older socket server lacks either capability. An omitted request ID identifies a notification, which the daemon ignores. An explicit null ID remains distinct.

- **Child process.** The GUI can own a `quantloadlyd serve --stdio` child. Closing the connection ends the notification stream.
- **Direct binding.** `quantloadlyd serve --socket <path>` binds a Unix-domain socket inside a user-private directory. Its path must fit in 103 bytes (104-byte `sun_path` minus NUL). The GUI checks `QUANTLOADLY_LAUNCHD_SOCKET`, then its conventional application support socket location, and falls back to a child.
- **LaunchAgent.** The bundled plist declares `SecureSocketWithKey` (`QUANTLOADLY_LAUNCHD_SOCKET`) and the daemon adopts the launchd file descriptor on demand. On startup it publishes a stable `~/Library/Application Support/Quantloadly/run/d.sock` symlink to the generated path inside a private `0700` directory, and removes only that symlink on shutdown. The agent runs at normal priority, since it carries out installations that the user is waiting for. After an update the GUI registers the agent again and uses a child process until the next launch.
- **Shutdown.** On `SIGTERM` or `SIGINT`, and when the stdio client disconnects, the daemon cancels its jobs and streams and waits up to 15 seconds for the jobs to record a result. The agent's `ExitTimeOut` of 20 seconds leaves room for this.
- **Socket checks & concurrency.** A directly bound socket has mode `0600`. Both sides check the peer's effective UID. Each connection dispatches up to 16 concurrent JSON-RPC requests asynchronously so slow calls do not block fast queries, while `devices.watch` subscribers share one daemon-wide usbmuxd watcher hub and `device.syslog.*` streams are bounded separately from sideload/refresh jobs. The Rust socket daemon exits after the idle interval when it has no connected clients or active background work. The Swift scheduling helper has a separate lifecycle.

## Implemented methods

| Area | Methods |
|---|---|
| Daemon | `daemon.hello`, `daemon.ping` |
| Devices | `devices.list`, `devices.watch`, `devices.apps.list`, `devices.pairing.export`, `devices.pairing.inject`, `device.syslog.start`, `device.syslog.stop` |
| Accounts | `accounts.list`, `accounts.teams`, `accounts.listCertificates`, `accounts.revokeCertificate`, `accounts.add`, `accounts.signOut`, `accounts.remove`, `accounts.login`, `accounts.requestSms2fa`, `accounts.submit2fa`, `accounts.cancel2fa` |
| IPA and jobs | `ipa.inspect`, `job.start`, `job.status`, `job.cancel` |
| Managed apps | `apps.list`, `apps.setAutoRefresh`, `apps.remove`, `refresh.now` |
| Settings | `settings.get`, `settings.set`, `anisette.status`, `anisette.checkServer`, `anisette.reset`, `profile.status` |

Job notifications include `job_id`, `stage`, `percent`, `message`, `terminal`, `installation_started`, and the optional `error_code`. The bounded output queue drops intermediate updates when full. A running connection makes a bounded attempt to deliver the single terminal event. Application errors carry `code`, `raw_code`, `message`, and `retryable` in the error data. Corrupt or incompatible persisted settings return `CONFIG_INVALID` instead of being replaced with defaults. Pairing injection and syslog streaming have backend endpoints and no controls in the app.

`job.start` and `refresh.now` accept an optional UUID in `client_job_id`. Repeating an accepted request with the same ID returns the existing ID without starting another operation. A client that lost the connection can query `job.status` with `job_id` and follow the latest saved stage. The daemon saves stage changes and terminal results in the private state database, with a one-hour lookup window and a 128-record bound. Status includes `installation_started`. `outcome_unknown` asks the user to check the device before repeating the operation. It is reported when a process stops after entering the device installation stage, and for every later error that is not a verdict of the device installer. Such a verdict, and any error of a Local Mac installation, is reported as `failed`. `installed_with_warning` indicates that the device reported success but the managed state could not be saved. `refresh_incomplete` means one or more selected apps were skipped or failed.

`devices.list` returns `device_error` with a domain error if the iOS device service fails. The available Local Mac entry can still be returned. A successful discovery with no iPhone or iPad returns `device_error: null`. `refresh.now` propagates discovery failures as errors. `accounts.teams` reads available Apple Developer teams for an authenticated account. With multiple teams, supply `team_id` for Apple ID jobs.

`accounts.login` answers `needs_2fa` with the challenge state: `session_id`, `method`, `trusted_phones`, `selected_phone_id`, `selected_phone_mode` and the optional `sms_error`. `sms_error` has the fields of an application error and says why Apple did not send the first SMS. The challenge then stays open. Its `method` is `trusted_device`, or `sms` without a selected phone if Apple accepts only SMS for the account.

`accounts.signOut` takes `apple_id` and removes its local login session while keeping the signing keys in the vault. `accounts.remove` also erases the local signing keys for that Apple ID. `accounts.listCertificates` lists Apple Development certificates for the active or specified `team_id`, and `accounts.revokeCertificate` revokes a certificate by `serial_number` (requiring `"confirmed": true`). Settings supports optional `allow_custom_local_anisette` and `custom_anisette_url` fields to permit custom `http://` or `https://` localhost/LAN Anisette v3 servers.

For device installation, use `pkcs12` with both `p12_path` and `mobileprovision_path`, or `apple_id_sideload` with an Apple ID. With Apple ID signing, `reuse_development_p12` selects an imported development key for the chosen team. The `ad_hoc_sign` mode does not use a configured P12. Signed export can use Ad Hoc, Apple ID, or a direct P12.

## Installation and refresh extensions

`daemon.hello` advertises `supports_install_identity`. The app falls back to its bundled daemon if an older socket service lacks this capability. Legacy `save_password` parameters are ignored.

- `devices.watch` with boolean `enabled` controls a per-connection subscription. On `devices.changed`, refresh the snapshot with `devices.list`. Disconnect cancels the listener.
- `job.start` accepts `expected_source_id` and `plugin_profiles` keyed by relative bundle path. `ipa.inspect` returns `has_embedded_profile` for each plugin. Presence alone does not establish validity.
- `apps.list` returns `apps`, `installations` and the last 100 `history` entries. Managed rows include `effective_expiry`, `next_refresh`, and `cache_bytes`. Input paths and recipes remain in the daemon. Removing managed inputs preserves the signing identity.
- `refresh.now` accepts a managed `app_id` and `force`. A no-op returns `started=false` and `waiting_for_device`. The terminal message counts refreshed, failed and skipped apps. A concurrent run may report `DEVICE_BUSY` asynchronously through job status. A pending or replaced source cannot be forced. An app stopped by `fatal_error` is retried only when `app_id` names it and `force` is set. The CLI reports a failure if any app failed. Skipped devices alone do not cause a nonzero exit.
- The helper reads `privacy_mode`, `notifications_enabled` and each row's `effective_expiry` from CLI status. Notifications default to off.

## Auto-Refresh settings in 1.2.0

Use `refresh_window_hours` (default 120) in application settings. The GUI offers 120, 114, …, 6 hours. Older `refresh_interval_minutes` inputs are ignored. Settings and CLI status responses omit that field. The expiry window and retry rules apply to scheduled work. Manual refresh remains available.
