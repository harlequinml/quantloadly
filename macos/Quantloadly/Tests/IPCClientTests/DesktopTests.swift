import Foundation
@testable import QuantloadlyDesktop
@testable import QuantloadlyHelper
@testable import QuantloadlyIPC
import SwiftUI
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
    func userAgentsMatchTheBundledOnes() throws {
        let resources = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Resources")
        for kind in LaunchAgentKind.allCases {
            let data = try Data(contentsOf: resources.appendingPathComponent(kind.plistName))
            var bundled = try #require(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
            // A user agent names its program by absolute path and belongs to no bundle.
            let program = try #require(bundled.removeValue(forKey: "BundleProgram") as? String)
            bundled["AssociatedBundleIdentifiers"] = nil
            bundled["Program"] = program
            let user = LaunchAgentManager.userAgentPlist(for: kind, executable: URL(fileURLWithPath: "/" + program))
            var relative = user
            relative["Program"] = program
            if let arguments = user["ProgramArguments"] as? [String] {
                relative["ProgramArguments"] = [program] + arguments.dropFirst()
            }
            #expect(relative as NSDictionary == bundled as NSDictionary, "\(kind.label)")
        }
    }

    @Test
    func userAgentsOfAnotherVersionAreReplaced() throws {
        let daemon = URL(fileURLWithPath: "/Applications/Quantloadly.app/Contents/MacOS/quantloadlyd")
        let current = LaunchAgentManager.userAgentPlist(for: .socketAgent, executable: daemon)
        // Only the helper works on its own schedule. The daemon serves the user's requests.
        #expect(current["ProcessType"] as? String == "Standard")
        #expect(current["LowPriorityIO"] == nil)

        func isOutdated(_ plist: [String: Any]) throws -> Bool {
            let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
            return LaunchAgentManager.isOutdated(data, expected: current)
        }
        #expect(try !isOutdated(current))
        #expect(try isOutdated(current.merging(["ProcessType": "Background", "LowPriorityIO": true]) { $1 }))
        #expect(try isOutdated(LaunchAgentManager.userAgentPlist(
            for: .socketAgent, executable: URL(fileURLWithPath: "/Volumes/Quantloadly/quantloadlyd")
        )))
        #expect(!LaunchAgentManager.isOutdated(Data("not a plist".utf8), expected: current))
    }

    @Test
    func timestampsWithAndWithoutFractions() {
        let instant = QLFormat.parseISO8601("2026-12-01T10:00:00Z")
        #expect(instant != nil)
        #expect(instant == QLFormat.parseISO8601("2026-12-01T15:00:00.000+05:00"))
        #expect(QLFormat.parseISO8601("invalid") == nil)
    }

    @Test @MainActor
    func finishedJobsAreDescribed() {
        func note(_ stage: String, _ message: String) -> JobProgressNotification {
            JobProgressNotification(
                jobId: "job", stage: stage, percent: 100, message: message, terminal: true,
                installationStarted: nil, errorCode: nil
            )
        }
        let model = AppViewModel()
        model.customName = "Demo"
        model.submittedOutcome = model.expectedOutcome(exportPath: "/tmp/Demo.ipa")
        let exported = model.finishedNotice(for: note("completed", "Exported Ad-hoc signed IPA to /tmp/Demo.ipa"))
        #expect(exported?.title.contains("Demo") == true)
        #expect(exported?.file?.path == "/tmp/Demo.ipa")
        #expect(exported?.succeeded == true)

        // The user has just cancelled the job, so nothing needs to be said.
        #expect(model.finishedNotice(for: note("cancelled", "Job cancelled")) == nil)

        let refreshed = model.finishedNotice(for: note("completed", "Refreshed 1 · Failed 0 · Skipped 2"))
        #expect(refreshed?.succeeded == true)
        #expect(refreshed?.title != exported?.title)
        #expect(model.finishedNotice(for: note("completed", "Refreshed 0 · Failed 0 · Skipped 2"))?.succeeded == false)

        // After a relaunch only the saved job ID is known.
        model.submittedOutcome = nil
        #expect(model.finishedNotice(for: note("completed", "Installation complete")) == nil)
        model.recoveryJobId = "job"
        #expect(model.finishedNotice(for: note("completed", "Installation complete"))?.succeeded == true)
        #expect(model.finishedNotice(for: note("cancelled", "Job cancelled"))?.succeeded == false)
    }

    @Test @MainActor
    func noticesStayCompactWhenTheWindowAsksForTheirSmallestSize() {
        let message = String(repeating: "Trust the developer on the device. ", count: 5)
        let strip = QLNoticeStrip {
            QLFinishedJobNotice(job: FinishedJob(title: "Installed", message: message), message: message) {}
        }
        // Taller notices push the bottom bar out of a window of the smallest size.
        #expect(NSHostingController(rootView: strip).sizeThatFits(in: .zero).height < 160)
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
    func helperCopiesAgreeOnTheEarlierOne() throws {
        let copies = try (0..<2).map { _ in
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/sleep")
            process.arguments = ["30"]
            try process.run()
            return process
        }
        defer { for copy in copies where copy.isRunning { copy.terminate() } }
        let first = copies[0].processIdentifier
        let second = copies[1].processIdentifier
        #expect(!ProcessStart.isAnyEarlier([second], than: first))
        #expect(ProcessStart.isAnyEarlier([first], than: second))
        #expect(!ProcessStart.isAnyEarlier([], than: second))

        // A copy that is already gone must not take the last one with it.
        copies[0].terminate()
        copies[0].waitUntilExit()
        #expect(!ProcessStart.isAnyEarlier([first], than: second))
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
