import AppKit
import Observation
import ServiceManagement

/// What macOS has to allow, as shown in Settings › Permissions.
@MainActor
@Observable
final class PermissionsModel {
    /// `nil` until the helper has answered.
    private(set) var notifications: NotificationAccess?

    @ObservationIgnored var send: (NotificationAccess.Message) -> Void = { NotificationAccess.send($0) }
    @ObservationIgnored var isHelperRunning: () -> Bool = { !DaemonLauncher.running.isEmpty }
    @ObservationIgnored var startHelper: () -> Void = { DaemonLauncher.ensureDaemonRunning() }
    @ObservationIgnored var open: (URL) -> Void = { NSWorkspace.shared.open($0) }
    /// The user asked before the helper could show the prompt.
    private var isRequestWaiting = false
    private var mayInvite = false
    private var observer: (any NSObjectProtocol)?

    static let notificationSettings = "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
    static let localNetworkSettings = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork"

    func start() {
        guard observer == nil else { return }
        observer = NotificationAccess.observe(.report) { [weak self] state in
            if let state { self?.receive(state) }
        }
        refresh()
    }

    func refresh() {
        if !isHelperRunning() { notifications = nil }
        send(.query)
    }

    /// Lets the helper show the first prompt. Called only when no update is offered: replacing the
    /// app ends the helper, and macOS then takes an unanswered prompt for a refusal.
    func allowFirstPrompt() {
        mayInvite = true
        if notifications == .notDetermined { send(.invite) }
    }

    func requestNotifications() {
        switch notifications {
        case .notDetermined: send(.request)
        case .denied: openNotificationSettings()
        case .allowed: break
        case nil:
            isRequestWaiting = true
            startHelper()
            send(.query)
        }
    }

    func receive(_ state: NotificationAccess) {
        notifications = state
        let isWaiting = isRequestWaiting
        isRequestWaiting = false
        switch state {
        case .notDetermined where isWaiting: send(.request)
        case .notDetermined where mayInvite: send(.invite)
        case .denied where isWaiting: openNotificationSettings()
        default: break
        }
    }

    func openNotificationSettings() {
        openSettings(Self.notificationSettings + "?id=" + DaemonLauncher.daemonBundleId)
    }

    func openLocalNetworkSettings() { openSettings(Self.localNetworkSettings) }

    func openLoginItems() { SMAppService.openSystemSettingsLoginItems() }

    private func openSettings(_ address: String) {
        if let url = URL(string: address) { open(url) }
    }
}

/// The two launchd services as one permission.
enum BackgroundAccess: Equatable {
    case allowed, needsApproval, off

    init(_ services: [LaunchAgentStatus]) {
        if services.contains(where: \.requiresApproval) {
            self = .needsApproval
        } else if services.allSatisfy(\.isRegistered) {
            self = .allowed
        } else {
            self = .off
        }
    }
}
