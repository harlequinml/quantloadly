# Manual verification

Record the tested commit and build, macOS version and SIP state, iOS version, connection type, and pass/fail for each step. Keep credentials, pairing records, account addresses, full device identifiers, and tokens out of shared logs. Use a separate macOS account or test machine, a disposable secondary Apple ID, and a sacrificial app whose data can be checked. The local remediation suite uses only synthetic fixtures and loopback servers.

## Maintainer verification

The maintainer reports a passing run on a clean Mac with SIP and Gatekeeper enabled and a physical iPhone. The run covered Apple ID sign-in with trusted-device and SMS 2FA, IPA installation over USB, and Wi-Fi Auto-Refresh after restarting the Mac with the GUI closed. The refreshed app retained its data. Signing and installation with a real P12 and Apple-issued profiles for an app with extensions also passed. The exact OS versions, device model, and tested commit were not supplied.

## Repeatable scenarios

| Scenario | Steps | Expected |
|---|---|---|
| USB and Wi-Fi discovery | Unlock and trust the test iPhone on USB. Enable Finder's Wi-Fi connection setting. Run `quantloadlyd cli devices`, unplug USB, keep both devices on the same network, then run it again. | The test device appears over USB and over Wi-Fi after the cable is removed. |
| Anisette and 2FA | In a fresh profile, confirm that "Allow Remote Anisette" is on. Check the provider disclosure on the sign-in form, then exercise trusted-device push, SMS delivery, resend, and verification. Turn off Remote Anisette in Settings, restart the app, and try sign-in again. | A fresh profile can sign in without a separate approval step. The saved off setting blocks sign-in after restart. Each SMS delivery action sends one request. A wrong code can be retried while the challenge is active. A cancelled or expired challenge cannot be submitted. |
| Sign-in after an update | With a device identity saved by 1.2.4 or earlier, sign in with SMS and then with a trusted device. Repeat with a single server selected in Settings. | No HTTP 503 appears. If Apple refuses the device identity, the message says so and another sign-in tries new identities. After a successful sign-in the next one reuses the saved identity. |
| Refused SMS | Choose SMS delivery and sign in while Apple refuses to send codes to the number, for example after several requests. Enter a code from a trusted device. Repeat and choose another trusted number. | Apple's reason is shown and the code entry stays open. Either code completes the sign-in without typing the password again. An account without Apple devices can only request another SMS. |
| USB install and Wi-Fi refresh | Install the disposable app over USB. Write a recognizable marker through the app. Enable refresh, close the GUI, and move the device to Wi-Fi. Schedule a due refresh in the test environment and record profile expiry before and after. Open the installed app after refresh. | The helper refreshes the same installation over Wi-Fi, expiry increases, and the marker persists. Repeat with an expired sign-in and verify the app surfaces reauthentication. |
| Job recovery | Start installing through the bundled stdio daemon and quit. Verify the confirmation. Keep the app running once, then choose Quit and reopen Quantloadly. Repeat through the socket daemon. | The GUI recovers the same job ID without submitting another installation. An interrupted or uncertain result offers a device check before retrying. |
| Auto-Refresh diagnostics | Disconnect the target device, expire the Apple session in a disposable test profile, and make that profile's cached IPA unavailable in separate runs. | The helper shows the specific action for each condition. A failed status query shows that status is unavailable. |
| Dynamic upload cleanup | Install a disposable IPA over USB and Wi-Fi. Repeat with cancellation during each upload phase and with a disconnect. Inspect temporary staging on the test device after reconnect. | Cancelled jobs stop and staging is eventually reclaimed. Standard fallback only occurs before install is requested, and a retry does not reinstall twice. |
| Pairing export and injection | Use the device view to confirm and cancel export to a private scratch directory. Inspect the exported file mode. Use the daemon's `devices.pairing.inject` endpoint with the test app, first for a permitted Documents destination and then for one outside Documents. | Confirmed export is mode `0600`, cancellation leaves the destination intact, and injection rejects paths outside Documents. Remove only the disposable exported key when done. |
| Enrollment and background lifecycle | Use a signed test build in `/Applications`. Register the agent, confirm both the helper and socket agent in System Settings → General → Login Items, then reboot the Mac without opening the GUI. Inspect helper and daemon activity, connect and disconnect the test phone, then reopen the app. Separately verify that disabled Auto-Refresh causes no periodic `cli status` process and that enabled Auto-Refresh checks every 300 seconds. Verify that the threshold menu runs from 120 to 6 hours in six-hour steps and retains the selected value after restart. | The helper starts automatically after reboot as a login item; Auto-Refresh runs while the GUI is closed; login item status reflects System Settings; the Rust daemon exits after idle. Record approval state and background refresh activity explicitly. |
| Local Mac wrapper | On an Apple Silicon Mac with SIP enabled, install a disposable signed IPA to the Mac and open the wrapped app. Reinstall the same bundle after making a user-visible change in that app. | The existing app's state is preserved, and native or different-identity bundles are untouched. Record any Gatekeeper or runtime failure. |
| Imported profiles and signing | Use authorized P12 material and Apple-issued profiles for a test app with extensions. Exercise missing and expired profiles, a tampered CMS envelope, wrong certificate, wrong device, and App ID/entitlement mismatch. Verify nested signatures and install on the intended test device. | Signing rejects missing or incompatible material. The OS accepts the correct build with its nested bundles. CMS signature and Apple-root chain verification are implemented and covered by synthetic vectors; the maintainer also verified a positive case with real Apple-issued material. |
| Vault migration and device binding | Start from a build with the legacy vault, sign in, then run the new build. Inspect `.vault_key` (`QLVK2` prefix, mode `0600`) and confirm the session still works. Copy the Quantloadly application-support directory to another Mac and try to read the session there. | The legacy vault migrates in place without losing sessions and the key file contains only the public salt; the copied vault cannot be decrypted on another Mac; a damaged or oversized vault is rejected without replacing the previous one. |
| Ad-hoc release artifacts | Build with `just release-local`, inspect the app and PKG payload, run `hdiutil verify`, and calculate SHA-256 checksums. | Verify the ad-hoc signature of the app inside both unsigned, unnotarized installers and compare digests with the published checksums. |

## Update acceptance

Use a new row per attempt. Keep the test model generic and omit identifiers. Previous maintainer observations above apply to an earlier build. These physical-device scenarios remain open for this build.

| Commit and build | macOS / SIP | iOS and model | Connection | Case | Expiry before and after | App ID count delta | Data marker and result |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Pending | | | | | | | |

1. Sign a test app and extension with a custom ID on USB. Record a marker in its container. Install the next version without entering the custom ID. Check the marker, one app icon, unchanged registered IDs and the displayed deadline. Repeat after restart with Auto-Refresh off and on. Add a new extension and verify the estimate changes by one.
2. Attempt the update with another team. Verify refusal before registration. Try two devices and verify their refresh schedules independently.
3. Switch USB to Wi-Fi, reboot, leave the GUI closed, verify renewal and check the marker. Expire a test session, sign in again, and verify only one alert per event. Test a cold launch with scheduling off and login registration off, then enable each control separately.
4. Disconnect during upload, then separately after the install command. Check the first keeps the earlier schedule. For the second, inspect the device before manually reconciling. Verify neither the scheduler nor Refresh all can select the previous IPA.
5. Check macOS 14, a previous database and vault, nested P12 profiles, and the experimental Local Mac wrapper on a SIP-enabled test Mac. Verify the Russian layout at the minimum window size.

## Checks for 1.1.0

These need a physical device, live Apple services or a clean Mac and were not run for this build.

1. Upgrade an installation of 1.0.1 that has a managed app. Check that `state.db.schema2-*.bak` appears, the app list and Auto-Refresh settings survive, and the next refresh keeps the same Bundle ID, extension IDs and team. Restore the backup as in [Restore the database](usage.md#restore-the-database) and open it with 1.0.1.
2. Sign an app with extensions using a real `.p12` and Apple-issued profiles, including a `.p12` that contains its intermediate certificate. Install it on the device.
3. Inject a `.deb` whose framework uses `Versions/Current` links. Check that the app launches on the device and that the nested signature verifies.
4. Install an IPA that uses App Groups and check that each extension reads the shared container.
5. Move the Quantloadly folder to another Mac. Check that Auto-Refresh pauses for sign-in, that `quantloadlyd cli vault-recover --confirm` renames the vault, and that signing in again resumes refresh.
6. With VoiceOver on and the interface in Russian, sign in, install an app and read an error. Check that no English text appears outside **Details**.

## Checks for 1.2.3

These need launchd, live Apple services or a physical device and were not run for this build.

1. Install 1.2.3 over 1.2.2 with Auto-Refresh on and open it. Log out and in again. Each time check that exactly one `QuantloadlyDaemon` process runs and that Settings shows both services as registered.
2. With the socket agent registered by 1.2.3 itself, start an export and read the daemon's priority with `ps -o pri= -p PID`. Under the background limit macOS reports 4. Then start an installation and check that the notice appears and that the path it names exists on the device.
3. Stop the agent with `launchctl kill SIGTERM gui/$(id -u)/com.quantloadly.app.agent` while an installation is being signed. The app must not stay unconfirmed, and its Auto-Refresh must go on. Repeat during the transfer and check the device before retrying.
4. Give a new name to an app that has translated names, and install it on a device set to one of those languages. Check the name on the Home Screen.
5. Enter a Bundle ID that belongs to another developer. Check that the message is about the Bundle ID and not about the App ID limit.

## Checks for 1.2.4

These need `SMAppService` and launchd on a real update and were not run for this build. The first command shows the steps and any error codes, the second one what launchd uses for the socket agent.

```sh
/usr/bin/log show --last 10m --predicate 'subsystem == "com.quantloadly.app" AND category == "services"'
launchctl print gui/$(id -u)/com.quantloadly.app.agent | grep -E 'exit timeout|spawn type'
```

1. Install 1.2.4 over 1.2.3 with Auto-Refresh on and open it. After about ten seconds the log must say `registered again` for both services. launchd must show `exit timeout = 20` and a `spawn type` other than `background`. Check that exactly one `QuantloadlyDaemon` process runs and that Settings shows both services as registered. Note whether macOS announces the background items again.
2. Quit and open the app again. `quantloadlyd serve --launchd-socket` must run with parent process 1. Start an export and check with `ps -o pri= -p PID` that its priority is not 4. Log out and in and repeat.
3. Start a long installation through the socket agent, quit the app, install the update and open it. The app must recover the job. The services are registered again only at a later launch without a saved job.
4. Remove the services in Settings, install the update and open it. The services must stay removed. Repeat with the items turned off in System Settings → General → Login Items.
5. With an older copy in `/Applications`, open the new version from the disk image. The services must keep pointing to `/Applications`.

## Checks for 1.2.5

These need a real Apple ID and a device and were not run for this build.

1. Run "Sign-in after an update" from the [repeatable scenarios](#repeatable-scenarios), including the SMS code.
2. Lock or disconnect the device after the installation stage has started. The app must report an unconfirmed result, list the app as unconfirmed and pause its Auto-Refresh. Install an app that the device refuses, for example one that needs a newer iOS version. The app must report a failure, and an app installed earlier must stay managed.
3. Install an IPA whose `Info.plist` and executable are read-only in the archive, with a changed name and a read-only `.dylib`. The app must open and show the new name.
