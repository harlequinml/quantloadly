# Apple protocol profile

The daemon uses the embedded profile unless the build pins an Ed25519 public key and a newer signed update has been imported or fetched. The repository does not ship a project key or an automatic download service. The CLI and IPC method `profile.status` report the active profile.

## Automatic checks

A distributor may set both `QUANTLOADLY_PROFILE_URL` and `QUANTLOADLY_PROFILE_PUBLIC_KEY` at compile time. The official GitHub builds set neither. The URL must point directly to a signed envelope over HTTPS without credentials, query parameters, fragments or redirects. Each daemon launch in serve mode checks the source in the background. A verified newer version is saved for the next process. The check sends no account material. The remote host can see the network address. Without both settings the daemon makes no update request.

## Keys

The repository contains no signing key and names no trusted update source. A distributor who wants updates creates a key outside the project, for example with OpenSSL 3:

```bash
openssl genpkey -algorithm ed25519 -out profile-signing.pem
openssl pkey -in profile-signing.pem -pubout -outform DER | tail -c 32 | xxd -p -c 64
```

The second command prints the 64 hexadecimal characters for `QUANTLOADLY_PROFILE_PUBLIC_KEY`. Keep `profile-signing.pem` offline and out of the repository.

`QUANTLOADLY_PROFILE_PUBLIC_KEY` accepts up to four keys separated by commas. An envelope is accepted when any of them signed it. To rotate a key, ship a build that trusts both the current and the next key, then sign new profiles with the next key, then drop the old key in a later build. Envelopes signed only by a retired key stop verifying; the daemon then uses the compiled-in profile until a newer envelope arrives.

## Offline import

1. Build the daemon with `QUANTLOADLY_PROFILE_PUBLIC_KEY` set.
2. Write the profile as UTF-8 JSON with a higher `profile_version`. `published_at` must be an RFC 3339 time. The optional `expires_at` field, also RFC 3339 and later than `published_at`, marks when the distributor stops vouching for the profile. Sign the exact bytes; whitespace changes invalidate the signature:

   ```bash
   openssl pkeyutl -sign -rawin -inkey profile-signing.pem -in profile.json -out profile.sig
   cat profile.sig profile.json > profile.envelope
   ```

   The envelope is the 64 raw Ed25519 signature bytes followed by the JSON payload, at most 64 KiB.
3. Run `quantloadlyd cli profile-import profile.envelope`. The daemon checks the signature, schema, dates, header values and version, then conditionally saves the envelope and version in SQLite in one statement. Equal and older versions are rejected.
4. Restart the daemon, then check `quantloadlyd cli profile-status`. The new process verifies the stored envelope again. Existing sessions in a running daemon retain their previous configuration.

## Failure handling

- No network, a timeout, an HTTP error, an oversized or unsigned response: the daemon keeps the profile it has and logs a warning.
- A stored envelope that no longer verifies (damaged, expired, or signed by a retired key) is ignored at startup; the compiled-in profile is used and the record is left in place. The daemon keeps starting even when the record cannot be read at all.
- A damaged record does not block a later import. A readable record keeps its version as the rollback watermark.
- `quantloadlyd cli profile-reset --confirm` removes the imported profile and its version history. Use it when a watermark from an unusable profile blocks a legitimate import. The built-in profile applies after the next daemon start.

The version check protects against a stale import while the local database is intact. Restoring an old database also restores its version history. A process running as the same user can change the database and is outside this protection.

## Request identity

GrandSlam uses the Mac identity of the active profile for Mac Anisette servers, because the identity that public servers advertise can be outdated and Apple then answers HTTP 503. Android and Windows servers keep the client information they advertise. Android and Windows markers are recognized in client information and user agent strings. Unmarked providers count as Mac. These markers describe the provider's claim and cannot establish the remote host's operating system. Xcode app tokens and Developer Services use the Mac claim. Login requests also carry the app name and its bundle identifier. A placeholder serial number is sent only when a device identity is registered. The saved device identity remembers the client information it was registered with; sign-in registers a new one when that differs, Apple refuses it, or no configured server knows it. Installations and Auto-Refresh never replace it. A pending second-factor challenge remains bound to the original provider and client information.

The profile controls plist and SMS content types, Xcode version, the bounded retry count and Mac identity. Android defaults fill missing identity fields when an Android provider supplies only part of the identity. Explicit two-factor choices and Apple-required SMS take precedence over the profile delivery order. Endpoint validation and redirect policy are independent of imported data.
