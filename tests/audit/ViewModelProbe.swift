import Foundation
import Observation
import os

private struct BehaviorMismatch: LocalizedError {
    let message: String

    init(_ message: String) {
        self.message = message
    }

    var errorDescription: String? { message }
}

@main
enum ViewModelProbe {
    @MainActor
    static func main() async {
        do {
            try await run()
        } catch {
            FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func run() async throws {
        guard let home = ProcessInfo.processInfo.environment["HOME"] else {
            throw BehaviorMismatch("Missing isolated home")
        }
        let directory = URL(fileURLWithPath: home, isDirectory: true)
        let pendingJobFile = directory.appendingPathComponent("pending-job")
        let model = AppViewModel(pendingJobFile: pendingJobFile)
        defer { model.shutdown() }
        await model.bootstrap()
        guard model.errorBanner == nil, model.settings.refreshThresholdOptions.count == 20,
              model.settings.refreshWindowHours == 36,
              model.signingMode == .appleIdSideload, model.profileStatus?.profileVersion == 1 else {
            throw BehaviorMismatch("Bootstrap did not load expected settings and profile")
        }

        switch CommandLine.arguments.dropFirst().first {
        case "inspection": try await checkInspection(model, in: directory)
        case "authentication": try await checkAuthentication(model, in: directory)
        case "job-recovery": try await checkJobRecovery(model, pendingJobFile: pendingJobFile)
        case "job-failure": try await checkJobFailure(model, pendingJobFile: pendingJobFile)
        case "job-outcome": try await checkJobOutcome(model, in: directory)
        case "log-privacy": try checkLogPrivacy(model)
        default: throw BehaviorMismatch("Unknown view-model probe scenario")
        }
    }

    @MainActor
    private static func checkJobFailure(_ model: AppViewModel, pendingJobFile: URL) async throws {
        let fixture = pendingJobFile.deletingLastPathComponent().appendingPathComponent("certificate-failure")
        try Data().write(to: fixture)
        await model.triggerRefreshNow(force: true)
        let deadline = ContinuousClock.now + .seconds(3)
        while model.failedJob == nil && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        guard let failed = model.failedJob, failed.errorCode == "APPLE_DEVELOPMENT_CERTIFICATE_UNAVAILABLE",
              model.savedJobID() == failed.jobId, !model.isJobBusy, !model.shouldConfirmQuit else {
            throw BehaviorMismatch("The certificate failure was lost or left the job running")
        }
        model.shutdown()

        let reopened = AppViewModel(pendingJobFile: pendingJobFile)
        defer { reopened.shutdown() }
        await reopened.bootstrap()
        let recoveryDeadline = ContinuousClock.now + .seconds(3)
        while reopened.recoveryJobId != nil && ContinuousClock.now < recoveryDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        guard reopened.failedJob == failed, !reopened.isJobBusy else {
            throw BehaviorMismatch("The certificate failure did not survive reopening")
        }
        reopened.dismissFailedJob()
        guard reopened.failedJob == nil, reopened.savedJobID() == nil else {
            throw BehaviorMismatch("Dismissing the certificate notice did not clear the saved job")
        }
    }

    @MainActor
    private static func checkJobOutcome(_ model: AppViewModel, in directory: URL) async throws {
        let package = directory.appendingPathComponent("newest.ipa")
        await model.inspectIPA(url: package)
        model.devices = [DeviceSummaryDTO(
            udid: "fixture", name: "Fixture", productType: nil, iosVersion: nil, architecture: nil,
            connection: "usb", paired: true, developerModeEnabled: true
        )]
        model.selectedDeviceUDID = "fixture"
        model.signingMode = .normalInstall
        // The reload after an installation ends with the profile status.
        model.profileStatus = nil
        await model.startJob()
        let deadline = ContinuousClock.now + .seconds(3)
        while (model.finishedJob == nil || model.profileStatus == nil) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        guard let finished = model.finishedJob, finished.title == "Installed: Newest", finished.succeeded,
              finished.file == nil, model.errorBanner == nil, !model.isJobBusy, model.savedJobID() == nil else {
            throw BehaviorMismatch("A successful installation was not reported")
        }
        await model.inspectIPA(url: package)
        guard model.finishedJob == nil else {
            throw BehaviorMismatch("Another package kept the previous installation notice")
        }
    }

    @MainActor
    private static func checkLogPrivacy(_ model: AppViewModel) throws {
        let sensitive = "📱 fixture@example.invalid 12345678-0123456789abcdef token: fixture-key /Users/fixture/Demo.ipa"
        let path = "/Users/fixture/Library/Application Support/Папка с пробелом/Имя IPA.ipa"
        guard AppViewModel.redactSensitiveDiagnostic("Error " + path) == "Error [redacted]" else {
            throw BehaviorMismatch("Diagnostic leaked a path with spaces")
        }
        let masked = "📱 [redacted] [redacted] [redacted] [redacted]"
        let history = (0..<1_000).map { "\($0) \(sensitive)" }
        let maskedHistory = (0..<1_000).map { "\($0) \(masked)" }
        model.isPrivacyMode = false
        model.installLogs = history
        guard model.visibleInstallLogs == history else {
            throw BehaviorMismatch("The console did not return the original logs with privacy mode off")
        }

        model.isPrivacyMode = true
        guard model.visibleInstallLogs == maskedHistory else {
            throw BehaviorMismatch("Enabling privacy mode did not hide sensitive data in existing logs")
        }
        let logUpdate = OSAllocatedUnfairLock(initialState: false)
        withObservationTracking {
            _ = model.visibleInstallLogs
        } onChange: {
            logUpdate.withLock { $0 = true }
        }
        model.appendLog(sensitive)
        let trimmed = model.visibleInstallLogs
        guard logUpdate.withLock({ $0 }), trimmed.count == 901,
              trimmed.dropLast().elementsEqual(maskedHistory.dropFirst(100)),
              trimmed.last?.hasSuffix(masked) == true else {
            throw BehaviorMismatch("The private log history was out of sync after trimming and appending")
        }

        model.isPrivacyMode = false
        guard model.visibleInstallLogs.first == history[100], model.visibleInstallLogs.last?.hasSuffix(masked) == true else {
            throw BehaviorMismatch("Turning privacy mode off exposed a log captured in privacy mode")
        }
        model.appendLog(sensitive)
        guard model.visibleInstallLogs.last?.hasSuffix(sensitive) == true else {
            throw BehaviorMismatch("A log captured with privacy mode off was unexpectedly masked")
        }
        model.isPrivacyMode = true
        guard model.visibleInstallLogs.count == 902, model.visibleInstallLogs.last?.hasSuffix(masked) == true else {
            throw BehaviorMismatch("Re-enabling privacy mode showed a stale or unmasked log history")
        }

        model.installLogs = [sensitive]
        guard model.visibleInstallLogs == [masked] else {
            throw BehaviorMismatch("Replacing the log history did not invalidate the cached view")
        }
        model.installLogs.removeAll()
        guard model.visibleInstallLogs.isEmpty else {
            throw BehaviorMismatch("Clearing the console left cached lines visible")
        }
    }

    @MainActor
    private static func checkJobRecovery(_ model: AppViewModel, pendingJobFile: URL) async throws {
        await model.triggerRefreshNow(force: true)
        guard let id = model.activeJobId, model.savedJobID() == id, model.shouldConfirmQuit else {
            throw BehaviorMismatch("The accepted stdio job was not saved or guarded on quit")
        }
        model.shutdown()

        let reopened = AppViewModel(pendingJobFile: pendingJobFile)
        defer { reopened.shutdown() }
        await reopened.bootstrap()
        let deadline = ContinuousClock.now + .seconds(3)
        while reopened.recoveryJobId != nil && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        guard reopened.progressStage == "interrupted", reopened.canCheckInstallation,
              reopened.savedJobID() == nil, !reopened.shouldConfirmQuit else {
            throw BehaviorMismatch("Reopening did not recover and clear the interrupted job")
        }
    }

    @MainActor
    private static func checkInspection(_ model: AppViewModel, in directory: URL) async throws {
        let slow = directory.appendingPathComponent("slow.ipa")
        let newest = directory.appendingPathComponent("newest.ipa")
        let ready = directory.appendingPathComponent("slow-ready")
        let earlier = Task { await model.inspectIPA(url: slow) }
        let deadline = ContinuousClock.now + .seconds(3)
        while !FileManager.default.fileExists(atPath: ready.path) {
            guard ContinuousClock.now < deadline else {
                earlier.cancel()
                throw BehaviorMismatch("Mock never received the first inspection request")
            }
            try await Task.sleep(for: .milliseconds(10))
        }
        await model.inspectIPA(url: newest)
        await earlier.value
        guard model.selectedIPAPath == newest.path, model.preflight?.bundleId == "com.example.newest",
              model.errorBanner == nil else {
            throw BehaviorMismatch("A late failure displaced the newer IPA")
        }

        model.selectedDeviceUDID = "fixture"
        model.installations = [InstallationDTO(
            deviceUdid: "fixture", originalBundleId: "com.example.newest",
            signedBundleId: "com.custom.installed", teamId: "TEAM", extensions: [:], version: "1", pending: false
        )]
        guard model.estimatedNewIDs == 0, model.finalBundleID == "com.custom.installed" else {
            throw BehaviorMismatch("An update would allocate another App ID")
        }
        model.selectedTeamID = "OTHER"
        guard model.blockingIssue != nil else { throw BehaviorMismatch("Team conflict was ignored") }
        model.selectedTeamID = nil
        model.installations = []
        model.customName = "Edited"
        model.customBundleId = "com.example.custom"
        model.tweakPaths = ["/fixture.dylib"]
        model.infoPlistEntries = [InfoPlistEntry(key: "Number", valueType: "Int", value: "oops")]
        guard model.blockingIssue != nil else { throw BehaviorMismatch("Invalid integer allowed") }
        await model.inspectIPA(url: newest)
        guard model.showReuseEdits, model.modificationCount == 0 else {
            throw BehaviorMismatch("Same-app edits applied without confirmation")
        }
        model.reusePackageEdits()
        guard model.modificationCount == 4 else { throw BehaviorMismatch("Edits lost") }
        await model.inspectIPA(url: directory.appendingPathComponent("different.ipa"))
        guard model.preflight?.bundleId == "com.other", !model.showReuseEdits, model.modificationCount == 0 else {
            throw BehaviorMismatch("Package edits leaked into another app")
        }
        guard !(await model.resetAnisette()), model.errorBanner != nil,
              !model.installLogs.contains(where: { $0.contains("Anisette state reset") }) else {
            throw BehaviorMismatch("Failed reset announced as success")
        }
        await model.inspectIPA(url: directory.appendingPathComponent("invalid.ipa"))
        guard model.preflight == nil, model.errorBanner?.contains("fixture inspection failed") == true else {
            throw BehaviorMismatch("An invalid selection left a usable preflight report")
        }
        guard model.selectedIPAPath == nil else {
            throw BehaviorMismatch("A failed inspection still looks as if it were running")
        }
        await model.startJob()
        guard model.activeJobId == nil else {
            throw BehaviorMismatch("The invalid IPA started an install job")
        }
        await model.inspectIPA(url: newest)
        guard model.preflight?.bundleId == "com.example.newest", model.errorBanner == nil else {
            throw BehaviorMismatch("A new selection did not recover from the previous failure")
        }
    }

    @MainActor
    private static func checkAuthentication(_ model: AppViewModel, in directory: URL) async throws {
        let email = "fixture@example.invalid"
        let blocked = await model.signInAppleID(email: email, password: "fixture")
        guard !blocked, model.pending2FASessionId == nil, model.authError?.contains("Remote Anisette") == true else {
            throw BehaviorMismatch("Sign-in should require consent")
        }

        await model.allowRemoteAnisette()
        guard model.settings.remoteConsentAccepted else {
            throw BehaviorMismatch("Could not save Remote Anisette consent")
        }
        let signedIn = await model.signInAppleID(
            email: email, password: "fixture", preferSms: true
        )
        guard !signedIn, model.pending2FASessionId == "fixture-session", model.pending2FAMethod == "sms",
              model.selectedPhoneId == 7, model.smsStatusMessage != nil else {
            throw BehaviorMismatch("Sign-in did not expose the SMS challenge")
        }

        await model.requestSMS2FA(phoneId: 9)
        guard model.selectedPhoneId == 9, model.smsStatusMessage != nil, model.authError == nil else {
            throw BehaviorMismatch("Could not request SMS on the alternate phone")
        }

        let wrongCode = await model.submit2FA(code: "000000")
        guard !wrongCode, model.pending2FASessionId == "fixture-session", model.authError == QLErrorText.describe(code: "APPLE_TWO_FACTOR_FAILED", detail: "Incorrect fixture code") else {
            throw BehaviorMismatch("A wrong code should leave the challenge available for retry")
        }
        let expired = await model.submit2FA(code: "123456")
        guard !expired, model.pending2FASessionId == nil, model.selectedPhoneId == nil,
              model.trustedPhones.isEmpty, model.authError == QLErrorText.describe(code: "APPLE_SESSION_EXPIRED", detail: "Fixture challenge expired") else {
            throw BehaviorMismatch("An expired challenge should clear the current 2FA state")
        }
        let submittedAgain = await model.submit2FA(code: "123456")
        guard !submittedAgain else {
            throw BehaviorMismatch("An expired challenge accepted another code")
        }

        let deadline = ContinuousClock.now + .seconds(3)
        let cancelled = directory.appendingPathComponent("challenge-cancelled")
        while !FileManager.default.fileExists(atPath: cancelled.path) {
            guard ContinuousClock.now < deadline else {
                throw BehaviorMismatch("The view model did not cancel the expired challenge")
            }
            try await Task.sleep(for: .milliseconds(10))
        }

        let secondLogin = await model.signInAppleID(
            email: email, password: "fixture", preferSms: true
        )
        guard !secondLogin, model.pending2FASessionId == "fixture-session-2" else {
            throw BehaviorMismatch("Sign-in did not recover after the expired challenge")
        }
        let authenticated = await model.submit2FA(code: "123456")
        guard authenticated, model.pending2FASessionId == nil, model.authError == nil,
              model.selectedAppleId == email, model.accounts.map(\.appleId) == [email] else {
            throw BehaviorMismatch("Successful 2FA did not select the signed-in account")
        }
    }
}
