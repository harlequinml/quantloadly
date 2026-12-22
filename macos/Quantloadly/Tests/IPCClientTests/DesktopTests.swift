import Foundation
@testable import QuantloadlyDesktop
@testable import QuantloadlyHelper
import Testing

@Suite("Desktop and helper")
struct DesktopTests {
    @Test @MainActor
    func diagnosticsMaskPartialAccounts() {
        let message = AppViewModel.redactSensitiveDiagnostic("al***@company.example token=private")
        #expect(!message.contains("company.example"))
        #expect(!message.contains("private"))
    }

    @Test
    func agentPlistNamesMatchLaunchLabels() {
        #expect(LaunchAgentManager.agentPlistName != LaunchAgentManager.helperPlistName)
        for kind in LaunchAgentKind.allCases {
            #expect(kind.plistName == kind.label + ".plist")
        }
    }

    @Test
    func timestampsWithAndWithoutFractions() {
        let instant = QLFormat.parseISO8601("2026-12-01T10:00:00Z")
        #expect(instant != nil)
        #expect(instant == QLFormat.parseISO8601("2026-12-01T15:00:00.000+05:00"))
        #expect(QLFormat.parseISO8601("invalid") == nil)
    }

    @Test
    func helperRecognizesTheRefreshSummary() {
        #expect(RefreshSummaryText.localized(from: "noise\nRefreshed 2 · Failed 1 · Skipped 3\n")?.isEmpty == false)
        #expect(RefreshSummaryText.counts(in: "Refreshed 2 · Failed 1 · Skipped 3") == [2, 1, 3])
        #expect(RefreshSummaryText.localized(from: "Refreshed soon") == nil)
        #expect(RefreshSummaryText.localized(from: "") == nil)
    }

    @Test
    func waitingForLaunchdStopsAtTheLimit() {
        var checks = 0
        #expect(LaunchAgentManager.wait(attempts: 5, interval: 0) { checks += 1; return checks == 3 })
        #expect(checks == 3)
        #expect(!LaunchAgentManager.wait(attempts: 2, interval: 0) { false })
    }

    @Test
    func replacingAProgramFileMarksItsProcessAsOutdated() throws {
        let files = FileManager.default
        let folder = files.temporaryDirectory.appendingPathComponent("ql-replaced-\(UUID().uuidString)")
        try files.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: folder) }
        let program = folder.appendingPathComponent("program")
        let source = URL(fileURLWithPath: "/bin/sleep")
        try files.copyItem(at: source, to: program)

        let process = Process()
        process.executableURL = program
        process.arguments = ["30"]
        try process.run()
        defer { process.terminate() }
        let pid = process.processIdentifier
        #expect(!RunningExecutable.isReplaced(pid: pid, executable: program))
        #expect(RunningExecutable.hasChildren(pid: getpid()))
        #expect(!RunningExecutable.hasChildren(pid: pid))

        try files.removeItem(at: program)
        #expect(!RunningExecutable.isReplaced(pid: pid, executable: program))
        try files.copyItem(at: source, to: program)
        #expect(RunningExecutable.isReplaced(pid: pid, executable: program))
    }

    @Test
    func daemonFromAnotherReleaseIsRecognized() {
        #expect(AppViewModel.isAnotherRelease("1.2.0", than: "1.2.1"))
        #expect(!AppViewModel.isAnotherRelease("1.2.1", than: "1.2.1"))
        #expect(!AppViewModel.isAnotherRelease("1.2.1", than: nil))
    }

    @Test
    func helperPreservesLastError() async {
        let output = await SubprocessRunner().run(
            binaryPath: "/bin/sh",
            arguments: ["-c", "printf '%20000s' x >&2; echo 'already running' >&2; exit 1"],
            timeout: 5
        )
        #expect(output.status == 1)
        #expect(output.stderr.count == 16 * 1024)
        #expect(String(bytes: output.stderr, encoding: .utf8)?.hasSuffix("already running\n") == true)
    }
}

@Suite("Localized daemon errors")
struct LocalizedDaemonErrorTests {
    @Test
    func everyKnownCodeHasTextAndKeepsTheDiagnostic() {
        for code in QLErrorText.knownCodes {
            let summary = QLErrorText.summary(for: code)
            #expect(summary?.isEmpty == false, "\(code)")
            let described = QLErrorText.describe(code: code, detail: "diagnostic 42")
            #expect(described.hasPrefix(summary ?? "-"))
            #expect(described.contains("diagnostic 42"))
        }
        #expect(QLErrorText.describe(code: "FUTURE_CODE", detail: " raw ") == "raw")
        #expect(QLErrorText.describe(code: nil, detail: "raw") == "raw")
        let summary = QLErrorText.summary(for: "DEVICE_LOCKED") ?? ""
        #expect(QLErrorText.describe(code: "DEVICE_LOCKED", detail: summary) == summary)
    }

    @Test
    func remoteFailuresShowTheLocalizedExplanation() throws {
        let details = try JSONDecoder().decode(
            IPCFailureDetails.self,
            from: Data(#"{"code":"APPLE_SESSION_EXPIRED","message":"session gone","retryable":false}"#.utf8)
        )
        let text = IPCClientError.remoteFailure(code: -32040, details: details).localizedDescription
        #expect(text.hasPrefix(QLErrorText.summary(for: "APPLE_SESSION_EXPIRED") ?? "-"))
        #expect(text.contains("session gone"))
    }

    @Test
    func jobStagesHaveTextAndOutcomesKeepTheDiagnostic() {
        for stage in ["queued", "connecting", "unpacking", "patching", "authenticating", "provisioning",
                      "signing", "packing", "uploading", "installing", "exporting", "refreshing", "running"] {
            #expect(QLStageText.activity(for: stage) != nil, "\(stage)")
        }
        let outcome = QLStageText.describeOutcome(stage: "refresh_incomplete", detail: "Refreshed 1 of 2")
        #expect(outcome.contains("Refreshed 1 of 2"))
        #expect(outcome.hasPrefix(QLStageText.outcome(for: "refresh_incomplete") ?? "-"))
        #expect(QLStageText.describeOutcome(stage: "new_stage", detail: "raw") == "raw")
    }
}
