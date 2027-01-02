import Foundation

extension AppViewModel {
    /// The version of the installed app, or `nil` outside the app bundle.
    nonisolated static var bundleVersion: String? {
        guard Bundle.main.bundleIdentifier == "com.quantloadly.app" else { return nil }
        return Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
    }

    nonisolated static func isAnotherRelease(_ daemonVersion: String, than appVersion: String? = bundleVersion) -> Bool {
        guard let appVersion, !appVersion.isEmpty else { return false }
        return daemonVersion != appVersion
    }

    /// Replacing the app would interrupt a job or a sign-in.
    var isUpdateUnsafe: Bool { isJobBusy || isAuthenticating || pending2FASessionId != nil }
}
