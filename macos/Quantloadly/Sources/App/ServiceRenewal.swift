import Foundation
import os
import ServiceManagement

/// Registers a background service again after an update of the app.
///
/// macOS keeps the launchd settings that a service had when it was registered. After an update
/// the service runs with the old settings or may not start at all, so `SMAppService.h` asks to
/// unregister and register it again.
struct ServiceRenewal {
    enum Step {
        case none
        /// The app quit before it could register the service again.
        case register
        case unregisterAndRegister
        /// Another version or another copy of the app wrote the plist in `~/Library/LaunchAgents`.
        case replaceUserAgent
    }

    /// Recorded in place of `copy` until the service is registered again.
    static let unfinished = "unfinished"
    private static let log = Logger(subsystem: "com.quantloadly.app", category: "services")

    let label: String
    /// The running copy of the app: its version and location.
    let copy: String
    let recordedCopy: () -> String?
    let record: (String) -> Void
    let status: () -> SMAppService.Status
    let isUserAgentOutdated: () -> Bool
    let unregister: () throws -> Void
    let isLoaded: () -> Bool
    let register: () throws -> Void
    let installUserAgent: () throws -> Void
    var interval: TimeInterval = 0.1

    var step: Step {
        let recorded = recordedCopy()
        guard recorded != copy else { return .none }
        switch status() {
        case .enabled:
            return .unregisterAndRegister
        case .notRegistered, .notFound:
            if isUserAgentOutdated() { return .replaceUserAgent }
            return recorded == Self.unfinished ? .register : .none
        default:
            // The user turned the service off in System Settings.
            return .none
        }
    }

    /// Stops the service if it is running. Whatever fails here, the next launch tries again.
    func run() {
        let step = step
        guard step != .none else { return }
        record(Self.unfinished)
        if step == .unregisterAndRegister {
            guard attempt("unregister", unregister) else { return }
            // launchd removes a running job asynchronously. Registering the service before that fails.
            let checks = LaunchAgentManager.agentExitTimeout * 10 + 10
            guard LaunchAgentManager.wait(attempts: checks, interval: interval, until: { !isLoaded() }) else { return }
        }
        // macOS can refuse the service for a moment after it was unregistered.
        let isRegistered = step != .replaceUserAgent && LaunchAgentManager.wait(attempts: 10, interval: interval * 5) {
            attempt("register", register) || isLoaded()
        }
        guard isRegistered || attempt("install a user agent", installUserAgent) else { return }
        record(copy)
        Self.log.notice("\(label, privacy: .public): registered again")
    }

    private func attempt(_ name: String, _ action: () throws -> Void) -> Bool {
        do {
            try action()
            return true
        } catch {
            // The description can contain a path with the user's name.
            let code = "\((error as NSError).domain) \((error as NSError).code)"
            Self.log.error("\(label, privacy: .public): could not \(name, privacy: .public): \(code, privacy: .public)")
            return false
        }
    }
}

extension LaunchAgentKind {
    /// Holds the copy of the app that registered this service.
    var registeredCopyKey: String { "ql.registeredCopy.\(label)" }
}

extension LaunchAgentManager {
    /// The version and location of the running app, or `nil` outside the app bundle.
    static var runningCopy: String? {
        AppViewModel.bundleVersion.map { "\($0) \(Bundle.main.bundleURL.path)" }
    }

    /// Returns `nil` where this copy of the app must not take the service over: outside the app
    /// bundle and on a read-only volume, such as the disk image it is installed from.
    static func renewal(of kind: LaunchAgentKind) -> ServiceRenewal? {
        let volume = try? Bundle.main.bundleURL.resourceValues(forKeys: [.volumeIsReadOnlyKey])
        guard let copy = runningCopy, volume?.volumeIsReadOnly != true else { return nil }
        let service = SMAppService.agent(plistName: kind.plistName)
        return ServiceRenewal(
            label: kind.label,
            copy: copy,
            recordedCopy: { UserDefaults.standard.string(forKey: kind.registeredCopyKey) },
            record: { UserDefaults.standard.set($0, forKey: kind.registeredCopyKey) },
            status: { service.status },
            isUserAgentOutdated: { isUserPlistStale(for: kind) },
            unregister: { try service.unregister() },
            isLoaded: { isJobLoaded(label: kind.label) },
            register: { try service.register() },
            installUserAgent: { try installUserAgents(for: [kind], smFailures: []) }
        )
    }

    static func needsRenewal(_ kind: LaunchAgentKind) -> Bool {
        renewal(of: kind).map { $0.step != .none } ?? false
    }

    /// Stops the service if it has to be registered again, so call this only when there is
    /// nothing to interrupt.
    static func renewAfterUpdate(_ kind: LaunchAgentKind) {
        changes.withLock { renewal(of: kind)?.run() }
    }

    /// Starts a renewal and returns `true` if the service needs one. The app then has to work
    /// without the service until the next launch.
    static func startRenewal(of kind: LaunchAgentKind) async -> Bool {
        await Task.detached(priority: .userInitiated) {
            guard needsRenewal(kind) else { return false }
            Task.detached(priority: .utility) { renewAfterUpdate(kind) }
            return true
        }.value
    }
}
