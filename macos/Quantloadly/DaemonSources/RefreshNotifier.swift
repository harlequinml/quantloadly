import Foundation
import os
#if SWIFT_PACKAGE
import QuantloadlyIPC
#endif
import UserNotifications

/// Posts the notifications of the helper: how each refresh ended, and apps that need the user.
@MainActor
final class RefreshNotifier: NSObject, UNUserNotificationCenterDelegate {
    var onOpen: (() -> Void)?
    private let logger = Logger(subsystem: "com.quantloadly.app.daemon", category: "Notifications")
    private var status: DaemonStatusSnapshot?
    private var isUpdating = false
    /// The app decides when the first prompt appears, see `NotificationAccess.Message.invite`.
    private var isInvited = false
    private var hasAskedForPermission = false
    private var observers: [any NSObjectProtocol] = []
    /// Apps whose failure the last result has already explained.
    private var explainedApps: Set<String> = []

    private static let lastFailureKey = "refreshResult.failure"
    private static let lastFailureDateKey = "refreshResult.failureDate"

    func activate() {
        UNUserNotificationCenter.current().delegate = self
        observers = [
            NotificationAccess.observe(.query) { [weak self] _ in
                Task { await self?.reportAccess() }
            },
            NotificationAccess.observe(.request) { [weak self] _ in
                Task { _ = await self?.isPermitted() }
            },
            NotificationAccess.observe(.invite) { [weak self] _ in
                guard let self else { return }
                isInvited = true
                Task { await self.askIfNeeded() }
            }
        ]
        Task { await reportAccess() }
    }

    private func reportAccess() async {
        let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        NotificationAccess.send(.report, NotificationAccess(status))
    }

    private func askIfNeeded() async {
        guard isInvited, !hasAskedForPermission, let status, status.autoRefreshEnabled,
              status.announcesResults || status.notificationsEnabled == true else { return }
        hasAskedForPermission = true
        _ = await isPermitted()
    }

    /// Takes the current settings and posts the optional expiry and action alerts.
    func update(_ status: DaemonStatusSnapshot) async {
        self.status = status
        guard status.autoRefreshEnabled, !isUpdating else { return }
        isUpdating = true
        defer { isUpdating = false }
        await askIfNeeded()
        guard status.notificationsEnabled == true else { return }
        let defaults = UserDefaults.standard
        for app in status.managedApps where app.autoRefresh {
            let key = "refreshAlert." + app.id
            let expiry = app.effectiveExpiry ?? app.profileExpiresAt
            let needsAction = app.status != "active" || app.inputUnavailable == true || app.lastError != nil
            let deadline = ISO8601.date(from: expiry)?.timeIntervalSinceNow ?? .infinity
            guard needsAction || deadline < 86_400 else {
                defaults.removeObject(forKey: key)
                continue
            }
            let event = expiry + (needsAction ? ".action." + app.status : ".expiry")
            guard defaults.string(forKey: key) != event else { continue }
            if needsAction, explainedApps.contains(app.id) {
                defaults.set(event, forKey: key)
                continue
            }
            let body = needsAction
                ? String(localized: "Auto-Refresh needs attention. Open Quantloadly for details.")
                : String(localized: "An app needs renewal within 24 hours. Connect your device.")
            guard await post(body, identifier: key, while: {
                self.status?.notificationsEnabled == true && self.status?.autoRefreshEnabled == true
            }) else { return }
            defaults.set(event, forKey: key)
        }
    }

    /// Tells how a refresh ended. Does not wait for delivery: the permission prompt may stay
    /// unanswered for hours, and the next refresh must not.
    func announce(_ report: RefreshReport?, timedOut: Bool, status: DaemonStatusSnapshot) {
        explainedApps = []
        guard status.announcesResults, let notice = RefreshNotice(
            report: report,
            timedOut: timedOut,
            missingInputs: Set(status.managedApps.filter { $0.inputUnavailable == true }.map(\.id)),
            hidesNames: status.privacyMode == true
        ) else { return }
        explainedApps = notice.failedApps
        let defaults = UserDefaults.standard
        guard !notice.repeats(
            defaults.string(forKey: Self.lastFailureKey),
            from: defaults.object(forKey: Self.lastFailureDateKey) as? Date
        ) else { return }
        Task {
            let identifier = "refreshResult." + UUID().uuidString
            guard await post(notice.body, headline: notice.headline, identifier: identifier) else { return }
            defaults.set(notice.failure, forKey: Self.lastFailureKey)
            defaults.set(notice.failure == nil ? nil : Date.now, forKey: Self.lastFailureDateKey)
        }
    }

    /// Shows the system prompt if the user has never answered it.
    private func isPermitted() async -> Bool {
        do {
            let isAllowed = try await UNUserNotificationCenter.current().requestAuthorization(options: [.alert])
            await reportAccess()
            return isAllowed
        } catch {
            await reportAccess()
            logger.error("Notifications unavailable: \(error.localizedDescription, privacy: .public)")
            return false
        }
    }

    private func post(
        _ body: String, headline: String = "", identifier: String, while isWanted: () -> Bool = { true }
    ) async -> Bool {
        guard await isPermitted(), isWanted() else { return false }
        let content = UNMutableNotificationContent()
        content.title = "Quantloadly"
        content.subtitle = headline
        content.body = body
        do {
            try await UNUserNotificationCenter.current()
                .add(UNNotificationRequest(identifier: identifier, content: content, trigger: nil))
            return true
        } catch {
            logger.error("Notification not delivered: \(error.localizedDescription, privacy: .public)")
            return false
        }
    }

    // The helper counts as the active app while its menu is open.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier else { return }
        await MainActor.run { onOpen?() }
    }
}

extension NotificationAccess {
    init(_ status: UNAuthorizationStatus) {
        switch status {
        case .notDetermined: self = .notDetermined
        case .denied: self = .denied
        default: self = .allowed
        }
    }
}

extension DaemonStatusSnapshot {
    var announcesResults: Bool { refreshResultsEnabled ?? true }
}

enum ISO8601 {
    static func date(from text: String) -> Date? {
        let withFraction = ISO8601DateFormatter(); withFraction.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let standard = ISO8601DateFormatter(); standard.formatOptions = [.withInternetDateTime]
        return withFraction.date(from: text) ?? standard.date(from: text)
    }
}
