import Foundation

/// User-facing text for the daemon's stable error codes (`ql_types::ErrorCode`).
///
/// The daemon reports a machine-readable code with an English diagnostic
/// message. The app shows the localized explanation for the code and keeps
/// the daemon's message as technical details for support and logs.
public enum QLErrorText {
    /// A shell command, the same in every language.
    private static let vaultRecoverCommand = "Quantloadly.app/Contents/MacOS/quantloadlyd cli vault-recover --confirm"

    private static let summaries: [String: String] = [
        "APPLE_CLIENT_INFO_MISMATCH":
            String(localized: "Apple rejected the device identity from the Anisette server.")
            + " " + String(localized: "Choose another server or reset Anisette in Settings."),
        "APPLE_TOKEN_PLATFORM_REJECTED":
            String(localized: "Apple rejected the sign-in token for this platform. Try another Anisette server."),
        "APPLE_INVALID_CREDENTIALS":
            String(localized: "Apple did not accept this Apple ID or password.")
            + " " + String(localized: "Check them at account.apple.com first: repeated attempts can lock the account."),
        "APPLE_SESSION_EXPIRED":
            String(localized: "The Apple ID session has expired. Sign in again."),
        "APPLE_GRAND_SLAM_UNAVAILABLE":
            String(localized: "Apple's service is unavailable. Try again later."),
        "APPLE_EDGE_REJECTED":
            String(localized: "Apple's servers refused the request. Try again later."),
        "APPLE_APP_ID_LIMIT_REACHED":
            String(localized: "The free team has no App IDs left for this week.")
            + " " + String(localized: "Update an installed app instead or wait until Apple releases them."),
        "APPLE_BUNDLE_ID_UNAVAILABLE":
            String(localized: "Apple does not allow this Bundle ID. It may belong to another team.")
            + " " + String(localized: "Choose a different Bundle ID."),
        "APPLE_ACTIVE_APP_LIMIT_REACHED":
            String(localized: "The free team already has the maximum number of apps on this device. Remove one before installing another."),
        "APPLE_ACCOUNT_LOCKED":
            String(localized: "Apple has locked this Apple ID.")
            + " " + String(localized: "Unlock it at iforgot.apple.com. If it is not locked there, change its password.")
            + " " + String(localized: "Then wait a day and sign in once."),
        "APPLE_SIGN_IN_PAUSED":
            String(localized: "Sign-in is paused so that Apple does not lock the account."),
        "APPLE_TWO_FACTOR_FAILED":
            String(localized: "Two-factor verification failed. Check the code and try again."),
        "APPLE_SMS_UNAVAILABLE":
            String(localized: "Apple could not send a verification code by text message."),
        "APPLE_DEVELOPMENT_CERTIFICATE_UNAVAILABLE":
            String(localized: "No usable Apple Development certificate is available for this team."),
        "APPLE_TEAM_SELECTION_REQUIRED":
            String(localized: "Choose an Apple Developer team before signing."),
        "APPLE_SIGNING_IDENTITY_CHANGED":
            String(localized: "The team or key used for this app is no longer available.")
            + " " + String(localized: "Check account access or reinstall with the same key."),
        "REMOTE_ANISETTE_CONSENT_REQUIRED":
            String(localized: "Allow Remote Anisette in Settings before signing in."),
        "MANAGED_APP_CHANGED":
            String(localized: "The app's Auto-Refresh settings changed while the job was running. Check the app and try again."),
        "DEVICE_BUSY":
            String(localized: "Another installation or refresh is already running for this device."),
        "DEVICE_UNTRUSTED":
            String(localized: "The device does not trust this Mac. Unlock it and confirm the trust prompt."),
        "DEVICE_LOCKED":
            String(localized: "The device is locked. Unlock it and try again."),
        "DEVICE_DEVELOPER_MODE_DISABLED":
            String(localized: "Developer Mode is off on the device. Turn it on in Settings › Privacy & Security."),
        "DEVICE_INSTALL_PROHIBITED":
            String(localized: "The device does not allow installing apps. Check its restrictions or device management."),
        "DEVICE_UNSUPPORTED_ARCHITECTURE":
            String(localized: "The app does not support this device's processor."),
        "DEVICE_INSUFFICIENT_STORAGE":
            String(localized: "The device does not have enough free space."),
        "DEVICE_WIFI_ASLEEP":
            String(localized: "The device is not reachable over Wi-Fi. Wake it or connect it with a cable."),
        "DEVICE_INSTALL_FAILED":
            String(localized: "The device refused to install the app."),
        "DEVICE_TRANSPORT_ERROR":
            String(localized: "The connection to the device was lost. Reconnect it and try again."),
        "IPA_ENCRYPTED_BINARY":
            String(localized: "The app is encrypted with FairPlay and cannot be signed. Use a decrypted copy."),
        "IPA_CORRUPT_ARCHIVE":
            String(localized: "The package is damaged or not a valid archive."),
        "IPA_INVALID_PLIST":
            String(localized: "The app contains an invalid property list."),
        "IPA_UNSUPPORTED_BUNDLE":
            String(localized: "The app or one of its components is not supported."),
        "IPA_PATH_TRAVERSAL_BLOCKED":
            String(localized: "The package contains paths outside the app and was rejected for safety."),
        "SIGNING_CERTIFICATE_INVALID":
            String(localized: "The signing certificate cannot be used. Check that it is current and matches its private key."),
        "SIGNING_PROFILE_INVALID":
            String(localized: "The provisioning profile cannot be used with this app, certificate or device."),
        "ENV_CLOCK_SKEW":
            String(localized: "This Mac's clock is wrong. Set the date and time automatically and try again."),
        "ENV_OFFLINE":
            String(localized: "This Mac is offline. Check the network connection."),
        "ENV_ANISETTE_UNAVAILABLE":
            String(localized: "The Anisette server is unavailable. Try again later or choose another server in Settings."),
        "ENV_KEYCHAIN_LOCKED":
            String(localized: "The keychain is locked. Unlock it and try again."),
        "VAULT_UNREADABLE":
            String(localized: "Saved Apple sessions and keys cannot be decrypted on this Mac.")
            + " " + String(localized: "Quit Quantloadly and run this command in Terminal:")
            + " " + vaultRecoverCommand + "."
            + " " + String(localized: "Then sign in again."),
        "IPC_UNAUTHORIZED_PEER":
            String(localized: "The background service refused a connection from an unknown process."),
        "IPC_SOCKET_PATH_TOO_LONG":
            String(localized: "The background service socket path is too long."),
        "IPC_PROTOCOL_ERROR":
            String(localized: "The app and the background service could not understand each other."),
        "CONFIG_INVALID":
            String(localized: "A setting or input is invalid."),
        "JOB_NOT_FOUND":
            String(localized: "The job is no longer known to the background service."),
        "JOB_CANCELLED":
            String(localized: "The job was cancelled."),
        "INTERNAL":
            String(localized: "An unexpected internal error occurred."),
    ]

    /// Every code with a localized explanation.
    public static var knownCodes: [String] { summaries.keys.sorted() }

    /// The localized explanation for `code`, or `nil` for an unknown code.
    public static func summary(for code: String) -> String? {
        summaries[code]
    }

    /// The localized explanation followed by the daemon's diagnostic text.
    ///
    /// For a paused sign-in, `rawCode` holds the seconds left.
    public static func describe(
        code: String?, detail: String, rawCode: String? = nil, now: Date = .now
    ) -> String {
        if code == "APPLE_SIGN_IN_PAUSED", let summary = summary(for: "APPLE_SIGN_IN_PAUSED"),
           let seconds = rawCode.flatMap(TimeInterval.init) {
            let time = now.addingTimeInterval(seconds).formatted(date: .abbreviated, time: .shortened)
            return describe(
                summary: summary + " " + String(localized: "You can try again after \(time)."), detail: detail
            )
        }
        let detail = detail.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let code, let summary = summary(for: code) else { return detail }
        // The number tells a wrong password from a refusal before the password was checked.
        if code == "APPLE_INVALID_CREDENTIALS", let rawCode, !detail.isEmpty, !detail.contains(rawCode) {
            return describe(summary: summary, detail: "\(detail) (\(rawCode))")
        }
        return describe(summary: summary, detail: detail)
    }

    private static func describe(summary: String, detail: String) -> String {
        guard !detail.isEmpty, detail != summary else { return summary }
        return String(localized: "\(summary)\nDetails: \(detail)")
    }
}
