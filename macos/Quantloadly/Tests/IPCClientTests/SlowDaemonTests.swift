import Foundation
@testable import QuantloadlyDesktop
@testable import QuantloadlyIPC
import Testing

/// A stand-in for the daemon that answers settings and team requests late.
@Suite("Slow daemon answers", .timeLimit(.minutes(1)))
struct SlowDaemonTests {
    private static let script = #"""
    #!/bin/sh
    while IFS= read -r line; do
        id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
        case "$line" in
            *settings.get*) /bin/sleep 0.6; result='{"refresh_window_hours":120,"privacy_mode":false}' ;;
            *accounts.teams*) /bin/sleep 0.6; result='{"teams":[]}' ;;
            *) result='{}' ;;
        esac
        printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
    done
    """#

    private func makeDaemon() throws -> URL {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("ql-slow-\(UUID().uuidString)")
        try Data(Self.script.utf8).write(to: file)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: file.path)
        return file
    }

    @Test @MainActor
    func aSettingChangedWhileSettingsLoadIsKept() async throws {
        let daemon = try makeDaemon()
        defer { try? FileManager.default.removeItem(at: daemon) }
        let model = AppViewModel(pendingJobFile: daemon.appendingPathExtension("job"))
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        await model.refreshAll()
        #expect(model.settingsLoaded)
        #expect(model.settings.refreshWindowHours == 120)

        let reload = Task { await model.refreshAll() }
        try await Task.sleep(for: .milliseconds(200))
        model.settings.refreshWindowHours = 48
        model.isPrivacyMode = true
        #expect(await model.saveSettings())
        await reload.value
        #expect(model.settings.refreshWindowHours == 48)
        #expect(model.isPrivacyMode)
    }

    @Test
    func requestsToAppleOutlastTheUsualTimeout() async throws {
        let daemon = try makeDaemon()
        defer { try? FileManager.default.removeItem(at: daemon) }
        let client = IPCClient(mode: .stdio(executablePath: daemon.path), requestTimeout: .milliseconds(200))
        defer { client.terminateChildSynchronously() }
        #expect(try await client.listDeveloperTeams(appleId: "fixture@example.invalid").isEmpty)
        await #expect(throws: IPCClientError.self) { _ = try await client.getSettings() }
    }
}
