import Darwin
import Foundation
import os
import ServiceManagement

public enum LaunchAgentTier: String, Sendable {
    case smAppService = "SMAppService (Registered)"
    case userLaunchAgent = "LaunchAgent (~/Library/LaunchAgents)"
    case stdioFallback = "Direct Child Process (--stdio fallback)"
}

public struct LaunchAgentStatus: Sendable, Equatable {
    public let tier: LaunchAgentTier
    public let detail: String
    public let requiresApproval: Bool

    public init(tier: LaunchAgentTier, detail: String, requiresApproval: Bool = false) {
        self.tier = tier
        self.detail = detail
        self.requiresApproval = requiresApproval
    }

    /// `requiresApproval` still counts as registered: the user only has to approve it.
    public var isRegistered: Bool {
        tier != .stdioFallback
    }
}

public enum LaunchAgentManagerError: LocalizedError, Sendable {
    case missingBundleExecutable(String)
    case launchctlFailed(command: String, status: Int32, message: String)

    public var errorDescription: String? {
        switch self {
        case .missingBundleExecutable(let name):
            return String(localized: "The application bundle is missing \(name).")
        case .launchctlFailed(let command, let status, let message):
            let trimmed = message.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty {
                return String(localized: "launchctl \(command) failed with exit status \(Int(status)).")
            }
            return String(localized: "launchctl \(command) failed: \(trimmed)")
        }
    }
}

enum LaunchAgentKind: CaseIterable, Sendable {
    case socketAgent
    case helper

    var plistName: String {
        switch self {
        case .socketAgent:
            return "com.quantloadly.app.agent.plist"
        case .helper:
            return "com.quantloadly.app.helper.plist"
        }
    }

    var label: String {
        switch self {
        case .socketAgent:
            return "com.quantloadly.app.agent"
        case .helper:
            return "com.quantloadly.app.helper"
        }
    }
}

/// Manages the two launchd jobs that keep Quantloadly working in the background:
/// the on-demand `quantloadlyd` socket agent and the Auto-Refresh menu-bar helper.
///
/// Both are normally registered through `SMAppService` using the plists embedded in
/// `Contents/Library/LaunchAgents`. Ad-hoc signed and non-`/Applications` builds cannot
/// use `SMAppService`; those fall back to per-user plists in `~/Library/LaunchAgents`
/// that use absolute `Program` paths.
public final class LaunchAgentManager {
    public static let agentPlistName = LaunchAgentKind.socketAgent.plistName
    public static let helperPlistName = LaunchAgentKind.helper.plistName
    /// Seconds launchd gives the daemon to stop its jobs and save their outcome before it
    /// kills it. The daemon itself waits up to 15 (`SHUTDOWN_TIMEOUT` in `ql-ipc`).
    static let agentExitTimeout = 20
    /// Set once an automatic or explicit registration decision has been made for this install.
    public static let registrationAttemptedKey = "ql.backgroundAgentRegistrationAttempted"

    private init() {}

    // MARK: - Status

    public static func currentStatus() -> LaunchAgentStatus {
        status(for: .socketAgent)
    }

    public static func helperStatus() -> LaunchAgentStatus {
        status(for: .helper)
    }

    public static func status() -> (agent: LaunchAgentStatus, helper: LaunchAgentStatus) {
        (status(for: .socketAgent), status(for: .helper))
    }

    private static func status(for kind: LaunchAgentKind) -> LaunchAgentStatus {
        let service = SMAppService.agent(plistName: kind.plistName)
        switch service.status {
        case .enabled:
            return LaunchAgentStatus(tier: .smAppService, detail: detail(for: kind, approved: true))
        case .requiresApproval:
            return LaunchAgentStatus(tier: .smAppService, detail: detail(for: kind, approved: false), requiresApproval: true)
        case .notRegistered, .notFound:
            let userPlist = userLaunchAgentsDirectory.appendingPathComponent(kind.plistName)
            if FileManager.default.fileExists(atPath: userPlist.path) {
                return LaunchAgentStatus(tier: .userLaunchAgent, detail: fallbackDetail(for: kind))
            }
            return LaunchAgentStatus(tier: .stdioFallback, detail: unregisteredDetail(for: kind))
        @unknown default:
            return LaunchAgentStatus(tier: .stdioFallback, detail: String(localized: "Unknown SMAppService status"))
        }
    }

    private static func detail(for kind: LaunchAgentKind, approved: Bool) -> String {
        switch (kind, approved) {
        case (.socketAgent, true):
            return String(localized: "Active in System Settings → Login Items")
        case (.socketAgent, false):
            return String(localized: "Requires approval in System Settings → General → Login Items")
        case (.helper, true):
            return String(localized: "Helper is a registered login item")
        case (.helper, false):
            return String(localized: "Helper requires approval in System Settings → General → Login Items")
        }
    }

    private static func fallbackDetail(for kind: LaunchAgentKind) -> String {
        switch kind {
        case .socketAgent:
            return String(localized: "Registered via ~/Library/LaunchAgents")
        case .helper:
            return String(localized: "Helper is a login item registered via ~/Library/LaunchAgents")
        }
    }

    private static func unregisteredDetail(for kind: LaunchAgentKind) -> String {
        switch kind {
        case .socketAgent:
            return String(localized: "Runs on demand while Quantloadly is open")
        case .helper:
            return String(localized: "Helper not registered; Auto-Refresh pauses after logout")
        }
    }

    // MARK: - Registration

    public static func register() throws {
        var fallbackKinds: [LaunchAgentKind] = []
        var smFailures: [String] = []

        for kind in LaunchAgentKind.allCases {
            let service = SMAppService.agent(plistName: kind.plistName)
            switch service.status {
            case .enabled, .requiresApproval:
                continue
            case .notRegistered, .notFound:
                do {
                    try service.register()
                } catch {
                    fallbackKinds.append(kind)
                    smFailures.append("\(kind.label): \(error.localizedDescription)")
                }
            @unknown default:
                fallbackKinds.append(kind)
            }
        }

        guard !fallbackKinds.isEmpty else { return }
        try installUserAgents(for: fallbackKinds, smFailures: smFailures)
    }

    public static func unregister() throws {
        // Remember the explicit decision so the launch-time attempt never re-registers.
        UserDefaults.standard.set(true, forKey: registrationAttemptedKey)

        var errors: [String] = []
        for kind in LaunchAgentKind.allCases {
            let service = SMAppService.agent(plistName: kind.plistName)
            switch service.status {
            case .enabled, .requiresApproval:
                do {
                    try service.unregister()
                } catch {
                    errors.append("\(kind.label): \(error.localizedDescription)")
                }
            case .notRegistered, .notFound:
                break
            @unknown default:
                break
            }
        }

        let fileManager = FileManager.default
        for kind in LaunchAgentKind.allCases {
            let userPlist = userLaunchAgentsDirectory.appendingPathComponent(kind.plistName)
            guard fileManager.fileExists(atPath: userPlist.path) else { continue }
            do {
                try bootout(label: kind.label)
                try fileManager.removeItem(at: userPlist)
            } catch {
                errors.append("\(kind.label): \(error.localizedDescription)")
            }
        }

        guard errors.isEmpty else {
            throw LaunchAgentManagerError.launchctlFailed(
                command: "unregister",
                status: 0,
                message: errors.joined(separator: "; ")
            )
        }
    }

    /// Registers both launch agents once per install when Auto-Refresh needs them.
    /// A user who explicitly unregistered is never auto-registered again, and a
    /// failed attempt is retried on the next launch.
    public static func ensureRegisteredIfNeeded(autoRefreshEnabled: Bool = true) {
        reconcileStaleUserAgentsIfNeeded()
        let defaults = UserDefaults.standard
        guard !defaults.bool(forKey: registrationAttemptedKey) else { return }
        guard autoRefreshEnabled else { return }
        let current = status()
        guard !(current.agent.isRegistered && current.helper.isRegistered) else { return }
        do {
            try register()
            defaults.set(true, forKey: registrationAttemptedKey)
        } catch {
            // Leave the flag unset so a later launch can retry after the user
            // approves the login item or fixes the bundle location.
        }
    }

    private static func reconcileStaleUserAgentsIfNeeded() {
        let staleKinds = LaunchAgentKind.allCases.filter { kind in
            let smStatus = SMAppService.agent(plistName: kind.plistName).status
            return (smStatus == .notRegistered || smStatus == .notFound) && isUserPlistStale(for: kind)
        }
        guard !staleKinds.isEmpty else { return }
        do {
            try installUserAgents(for: staleKinds, smFailures: [])
        } catch {
            // The agents were registered before and are now gone. Allow another
            // automatic attempt. An explicit unregister leaves no plist to replace.
            UserDefaults.standard.removeObject(forKey: registrationAttemptedKey)
        }
    }

    private static func isUserPlistStale(for kind: LaunchAgentKind) -> Bool {
        let url = userLaunchAgentsDirectory.appendingPathComponent(kind.plistName)
        guard let data = try? Data(contentsOf: url), let expected = try? fallbackPlist(for: kind) else { return false }
        return isOutdated(data, expected: expected)
    }

    /// Whether another version or another copy of the app wrote this plist.
    static func isOutdated(_ data: Data, expected: [String: Any]) -> Bool {
        guard let plist = try? PropertyListSerialization.propertyList(from: data, format: nil) as? NSDictionary else {
            return false
        }
        return !plist.isEqual(to: expected)
    }

    // MARK: - Fallback LaunchAgents

    private static func installUserAgents(
        for kinds: [LaunchAgentKind],
        smFailures: [String]
    ) throws {
        let fileManager = FileManager.default
        let directory = userLaunchAgentsDirectory
        try fileManager.createDirectory(at: directory, withIntermediateDirectories: true)

        var writtenFiles: [URL] = []
        var bootstrappedLabels: [String] = []
        // A job with the same label may already be loaded by another copy of the app
        // (for example an SMAppService registration for the /Applications build).
        // Bootstrapping it again fails with an unhelpful EIO, so leave it alone
        // unless its user plist points at an outdated relocated bundle path.
        let pendingKinds = kinds.filter { isUserPlistStale(for: $0) || !isJobLoaded(label: $0.label) }
        guard !pendingKinds.isEmpty else { return }
        do {
            var plistURLs: [URL] = []
            for kind in pendingKinds {
                let plist = try fallbackPlist(for: kind)
                let data = try PropertyListSerialization.data(
                    fromPropertyList: plist,
                    format: .xml,
                    options: 0
                )
                let url = directory.appendingPathComponent(kind.plistName)
                try data.write(to: url, options: .atomic)
                writtenFiles.append(url)
                plistURLs.append(url)
            }
            for (index, kind) in pendingKinds.enumerated() {
                if isJobLoaded(label: kind.label) {
                    try? bootout(label: kind.label)
                    // launchd removes a running job asynchronously. Until it is gone,
                    // bootstrap fails or finds the outdated job.
                    _ = wait(attempts: agentExitTimeout * 10 + 10, interval: 0.1) { !isJobLoaded(label: kind.label) }
                }
                try bootstrapAgent(label: kind.label, plistURL: plistURLs[index])
                bootstrappedLabels.append(kind.label)
            }
        } catch {
            for label in bootstrappedLabels {
                _ = try? runLaunchctl(["bootout", "\(guiDomain)/\(label)"])
            }
            for url in writtenFiles {
                try? fileManager.removeItem(at: url)
            }
            let detail = (smFailures + [error.localizedDescription]).joined(separator: "; ")
            throw LaunchAgentManagerError.launchctlFailed(
                command: "bootstrap",
                status: 0,
                message: detail
            )
        }
    }

    private static func fallbackPlist(for kind: LaunchAgentKind) throws -> [String: Any] {
        switch kind {
        case .helper:
            guard let helper = helperExecutableURL else {
                throw LaunchAgentManagerError.missingBundleExecutable("QuantloadlyDaemon")
            }
            return userAgentPlist(for: kind, executable: helper)
        case .socketAgent:
            guard let daemon = daemonExecutableURL else {
                throw LaunchAgentManagerError.missingBundleExecutable("quantloadlyd")
            }
            return userAgentPlist(for: kind, executable: daemon)
        }
    }

    /// The bundled plist with absolute paths in place of `BundleProgram`.
    static func userAgentPlist(for kind: LaunchAgentKind, executable: URL) -> [String: Any] {
        switch kind {
        case .helper:
            return [
                "Label": kind.label,
                "Program": executable.path,
                "RunAtLoad": true,
                "KeepAlive": ["SuccessfulExit": false],
                "ProcessType": "Background",
                "LowPriorityIO": true,
            ]
        case .socketAgent:
            return [
                "Label": kind.label,
                "Program": executable.path,
                "ProgramArguments": [
                    executable.path,
                    "serve",
                    "--launchd-socket",
                    "QuantloadlyIPC",
                    "--idle-timeout-secs",
                    "60",
                ],
                "RunAtLoad": false,
                "KeepAlive": false,
                "ExitTimeOut": agentExitTimeout,
                // The daemon runs what the user has just started. As a "Background" job it
                // signs several times slower.
                "ProcessType": "Standard",
                "Sockets": [
                    "QuantloadlyIPC": [
                        "SecureSocketWithKey": "QUANTLOADLY_LAUNCHD_SOCKET",
                        "SockPathMode": 384,
                    ],
                ],
            ]
        }
    }

}
