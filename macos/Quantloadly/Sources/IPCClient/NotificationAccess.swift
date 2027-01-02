import Foundation

/// Whether macOS lets the helper show notifications.
///
/// macOS grants this to the helper, and only the helper can ask for it or read it. The app and
/// the helper therefore exchange the messages below as distributed notifications. Any process of
/// the user can send them, so they carry only this state and can at most show the system prompt.
public enum NotificationAccess: String, Sendable {
    case notDetermined, allowed, denied

    public enum Message: String, Sendable, CaseIterable {
        /// App to helper: report the current state.
        case query
        /// App to helper: the user wants the system prompt now.
        case request
        /// App to helper: a good moment for the prompt, if the settings need notifications.
        case invite
        /// Helper to app: the state, as the object of the notification.
        case report

        public var name: Notification.Name {
            Notification.Name("com.quantloadly.app.notificationAccess.\(rawValue)")
        }
    }

    public static func send(_ message: Message, _ state: NotificationAccess? = nil) {
        DistributedNotificationCenter.default().postNotificationName(
            message.name, object: state?.rawValue, userInfo: nil, deliverImmediately: true
        )
    }

    /// Calls `handler` on the main actor until the returned token is removed.
    @MainActor
    public static func observe(
        _ message: Message, _ handler: @escaping @MainActor @Sendable (NotificationAccess?) -> Void
    ) -> any NSObjectProtocol {
        DistributedNotificationCenter.default().addObserver(forName: message.name, object: nil, queue: .main) { note in
            let state = (note.object as? String).flatMap(NotificationAccess.init)
            MainActor.assumeIsolated { handler(state) }
        }
    }
}
