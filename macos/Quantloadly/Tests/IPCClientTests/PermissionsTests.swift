import Foundation
@testable import QuantloadlyDesktop
@testable import QuantloadlyHelper
import QuantloadlyIPC
import Testing
import UserNotifications

/// No test sends a real distributed notification: a running helper would answer it.
@Suite("Permissions")
@MainActor
struct PermissionsTests {
    private final class Log {
        var sent: [NotificationAccess.Message] = []
        var opened: [URL] = []
        var starts = 0
        var isHelperRunning = true
    }

    private func make() -> (PermissionsModel, Log) {
        let model = PermissionsModel()
        let log = Log()
        model.send = { log.sent.append($0) }
        model.open = { log.opened.append($0) }
        model.startHelper = { log.starts += 1 }
        model.isHelperRunning = { log.isHelperRunning }
        return (model, log)
    }

    @Test
    func theButtonAsksOnceAndThenLeadsToSystemSettings() {
        let (model, log) = make()
        model.receive(.notDetermined)
        #expect(log.sent.isEmpty)
        model.requestNotifications()
        #expect(log.sent == [.request])

        model.receive(.denied)
        #expect(log.opened.isEmpty)
        model.requestNotifications()
        #expect(log.sent == [.request])
        #expect(log.opened.map(\.absoluteString) == [
            "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=com.quantloadly.app.daemon"
        ])

        model.receive(.allowed)
        model.requestNotifications()
        #expect(log.sent.count == 1 && log.opened.count == 1)
    }

    @Test
    func aRequestWaitsUntilTheHelperHasStarted() {
        let (model, log) = make()
        log.isHelperRunning = false
        model.requestNotifications()
        #expect(log.starts == 1)
        #expect(log.sent == [.query])
        model.receive(.notDetermined)
        #expect(log.sent == [.query, .request])
        // The click is used up. A later report must not show the prompt again.
        model.receive(.notDetermined)
        #expect(log.sent == [.query, .request])
    }

    @Test
    func theFirstPromptWaitsForTheUpdateCheck() {
        let (model, log) = make()
        model.receive(.notDetermined)
        #expect(log.sent.isEmpty)
        model.allowFirstPrompt()
        #expect(log.sent == [.invite])
        // A helper that starts later is invited too, one that has an answer is not.
        model.receive(.notDetermined)
        #expect(log.sent == [.invite, .invite])
        model.receive(.denied)
        model.receive(.allowed)
        #expect(log.sent.count == 2 && log.opened.isEmpty)
    }

    @Test
    func theStateOfAStoppedHelperIsUnknown() {
        let (model, log) = make()
        model.receive(.allowed)
        model.refresh()
        #expect(model.notifications == .allowed)
        log.isHelperRunning = false
        model.refresh()
        #expect(model.notifications == nil)
    }

    @Test
    func systemStatesAreMapped() {
        #expect(NotificationAccess(UNAuthorizationStatus.notDetermined) == .notDetermined)
        #expect(NotificationAccess(UNAuthorizationStatus.denied) == .denied)
        #expect(NotificationAccess(UNAuthorizationStatus.authorized) == .allowed)
        #expect(NotificationAccess(UNAuthorizationStatus.provisional) == .allowed)
        #expect(Set(NotificationAccess.Message.allCases.map(\.name)).count == 4)
    }

    @Test
    func backgroundActivityNeedsBothServices() {
        let on = LaunchAgentStatus(tier: .smAppService, detail: "")
        let own = LaunchAgentStatus(tier: .userLaunchAgent, detail: "")
        let waiting = LaunchAgentStatus(tier: .smAppService, detail: "", requiresApproval: true)
        let off = LaunchAgentStatus(tier: .stdioFallback, detail: "")
        #expect(BackgroundAccess([on, on]) == .allowed)
        #expect(BackgroundAccess([on, own]) == .allowed)
        #expect(BackgroundAccess([on, waiting]) == .needsApproval)
        #expect(BackgroundAccess([off, waiting]) == .needsApproval)
        #expect(BackgroundAccess([on, off]) == .off)
    }
}
