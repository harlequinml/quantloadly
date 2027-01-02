import AppKit
import Foundation

extension AppViewModel {
    /// Groups typed by the user. Blank items between commas are ignored.
    var requestedAppGroups: [String] {
        appGroupList.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
    }

    private func packageRecipe() -> [String: Any] {
        var overrides: [String: Any] = [:]
        for entry in infoPlistEntries where !entry.key.isEmpty {
            switch entry.valueType {
            case "Bool": overrides[entry.key] = (entry.value.lowercased() == "true")
            case "Int": overrides[entry.key] = Int(entry.value)
            default: overrides[entry.key] = entry.value
            }
        }

        return [
            "app_groups": usesAppleID ? requestedAppGroups : [],
            "custom_name": customName.isEmpty ? NSNull() : customName,
            "custom_version": customVersion.isEmpty ? NSNull() : customVersion,
            "custom_bundle_id": customBundleId.isEmpty ? NSNull() : customBundleId,
            "enable_file_sharing": enableFileSharing,
            "remove_device_limitations": removeDeviceLimitations,
            "remove_all_plugins": false,
            "remove_plugins": Array(removedPluginPaths),
            "info_plist_overrides": overrides,
            "info_plist_removals": [String](),
            "inject_tweaks": tweakPaths,
            "hooking_runtime": hookingRuntime,
            "hooking_runtime_path": hookingRuntimePath.isEmpty ? NSNull() : hookingRuntimePath
        ]
    }

    func buildJobParams(ipaPath: String, exportPath: String?, jobID: String) -> [String: Any] {
        let selectedDevice = devices.first { $0.udid == selectedDeviceUDID }
        let isLocalMac = selectedDevice?.connection == "local_mac"

        let export = signingMode == .exportIpa
        let useDevelopmentP12 = usesAppleID && reuseDevelopmentP12
        let directP12 = signingMode == .pkcs12 || (export && exportSigned && exportSigning == .pkcs12)
        let sendsP12 = directP12 || useDevelopmentP12
        return [
            "client_job_id": jobID,
            "ipa_path": ipaPath,
            "expected_source_id": preflight?.bundleId ?? "",
            "plugin_profiles": directP12 ? pluginProfiles : [:],
            "target_udid": (export ? nil : selectedDeviceUDID) ?? NSNull(),
            "install_on_local_mac": !export && isLocalMac,
            "signing_mode": signingMode.rawValue,
            "export_path": exportPath ?? NSNull(),
            "export_signed": exportSigned,
            "apple_id": (usesAppleID ? selectedAppleId : nil) ?? NSNull(),
            "team_id": (usesAppleID ? selectedTeamID : nil) ?? NSNull(),
            "p12_path": sendsP12 && !p12Path.isEmpty ? p12Path : NSNull(),
            "p12_password": sendsP12 && !p12Password.isEmpty ? p12Password : NSNull(),
            "reuse_development_p12": useDevelopmentP12,
            "mobileprovision_path": directP12 && !mobileprovisionPath.isEmpty ? mobileprovisionPath : NSNull(),
            "custom_entitlements_path": NSNull(),
            "recipe": packageRecipe(),
            "auto_refresh": autoRefresh,
            "ignore_preflight_errors": settings.ignorePreflightErrors,
            "dynamic_upload": settings.dynamicUpload,
            "upload_chunk_mb": settings.uploadChunkMb
        ]
    }

    public func startJob() async {
        guard let client, let ipaPath = selectedIPAPath, preflight != nil,
              !isJobBusy else { return }
        let requestID = beginJob()
        defer { finishJobStart(requestID) }
        let target = selectedDeviceUDID
        let mode = signingMode
        errorBanner = nil
        if let issue = blockingIssue { errorBanner = issue; return }
        guard await validateSigningPrerequisites(for: ipaPath) else { return }
        if let issue = blockingIssue { errorBanner = issue; return }
        var exportPath: String?
        if signingMode == .exportIpa {
            let panel = NSSavePanel()
            panel.nameFieldStringValue = "Quantloadly-Export.ipa"
            if panel.runModal() == .OK {
                exportPath = panel.url?.path
            } else {
                return
            }
        }

        await startListening(client: client)
        guard selectedIPAPath == ipaPath, preflight != nil, signingMode == mode,
              mode == .exportIpa || (selectedDeviceUDID == target && devices.contains { $0.udid == target }) else {
            errorBanner = String(localized: "The selected IPA, device, or signing mode changed. Review the selection and start again.")
            return
        }
        let requestedJobID = requestID.uuidString.lowercased()
        let params = buildJobParams(ipaPath: ipaPath, exportPath: exportPath, jobID: requestedJobID)
        let paramsData: Data
        do {
            paramsData = try JSONSerialization.data(withJSONObject: await handOverFiles(params, jobID: requestedJobID))
        } catch {
            agentFiles.remove(requestedJobID)
            self.errorBanner = error.localizedDescription
            appendLog("The job could not be prepared: \(error.localizedDescription)")
            return
        }
        submittedOutcome = expectedOutcome(exportPath: exportPath)
        do {
            try recordJobSubmission(requestedJobID)
            let jobId = try await client.startJob(paramsJSON: paramsData)
            guard jobStartID == requestID else { return }
            appendLog("Started job \(jobId) [\(mode.label)]")
            acceptJob(jobId)
        } catch {
            handleJobRequestFailure(error)
        }
    }

    private func validateSigningPrerequisites(for ipaPath: String) async -> Bool {
        let startingMode = signingMode
        guard await checkTweakInputs() else { return false }
        let startingAccount = selectedAppleId
        let startingExport = exportSigning
        if usesAppleID {
            guard selectedAppleId != nil else {
                errorBanner = String(localized: "Sign in with an Apple ID before starting")
                return false
            }
            if developerTeams.isEmpty { await loadDeveloperTeams() }
            guard selectedIPAPath == ipaPath && startingMode == signingMode
                && startingAccount == selectedAppleId && startingExport == exportSigning else {
                errorBanner = String(localized: "The selected IPA or signing options changed. Review them and start again.")
                return false
            }
            guard selectedTeamID != nil else {
                if errorBanner == nil { errorBanner = String(localized: "Choose an Apple Developer team for this job") }
                return false
            }
        }
        let needsP12 = signingMode == .pkcs12 || (usesAppleID && reuseDevelopmentP12)
            || (signingMode == .exportIpa && exportSigned && exportSigning == .pkcs12)
        if needsP12 && p12Path.isEmpty {
            errorBanner = String(localized: "Choose a .p12 file in Settings")
            return false
        }
        if signingMode == .pkcs12 && mobileprovisionPath.isEmpty {
            errorBanner = String(localized: "Choose a provisioning profile in Settings")
            return false
        }
        return true
    }

    public func cancelActiveJob() async {
        guard let client, let jobId = activeJobId else { return }
        do {
            guard try await client.cancelJob(id: jobId) else {
                errorBanner = String(localized: "The job is no longer running.")
                return
            }
        } catch { errorBanner = error.localizedDescription; return }
        appendLog("Requested cancellation for job \(jobId)")
    }

    public func triggerRefreshNow(force: Bool = false, automatic: Bool = false, appId: String? = nil) async {
        guard let client, !isJobBusy else { return }
        let requestID = beginJob()
        defer { finishJobStart(requestID) }
        await startListening(client: client)
        do {
            try recordJobSubmission(requestID.uuidString.lowercased())
            let res = try await client.triggerRefreshNow(force: force, jobId: submittedJobId, appId: appId)
            guard jobStartID == requestID else { return }
            let appsText = res.dueCount == 1 ? "1 app" : "\(res.dueCount) apps"
            if res.started == true, let jid = res.jobId {
                acceptJob(jid)
                appendLog("Auto-Refresh started for \(appsText)")
            } else {
                clearSavedJob()
                if !automatic {
                    errorBanner = res.waitingForDevice == true
                        ? String(localized: "Connect the target iPhone or iPad.")
                        : String(localized: "No eligible apps to refresh.")
                    appendLog("Background refresh check: \(appsText) due")
                }
            }
        } catch {
            handleJobRequestFailure(error)
        }
    }

    private func beginJob() -> UUID {
        let id = UUID()
        finishedJob = nil
        submittedOutcome = nil
        // The previous job left its last stage here.
        progressStage = "queued"
        progressPercent = 0
        progressMessage = ""
        jobStartID = id
        return id
    }

    private func finishJobStart(_ id: UUID) {
        guard jobStartID == id else { return }
        jobStartID = nil
        submittedJobId = nil
        pendingProgress.removeAll()
        p12Password = ""
    }

    private func acceptJob(_ id: String) {
        activeJobId = id
        for note in pendingProgress where note.jobId == id {
            updateProgress(note)
        }
    }

    private func recordJobSubmission(_ id: String) throws {
        try FileManager.default.createDirectory(
            at: pendingJobFile.deletingLastPathComponent(),
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        try Data(id.utf8).write(to: pendingJobFile, options: .atomic)
        submittedJobId = id
        failedJob = nil
    }

    func savedJobID() -> String? {
        guard let handle = try? FileHandle(forReadingFrom: pendingJobFile) else { return nil }
        defer { try? handle.close() }
        guard let bytes = try? handle.read(upToCount: 37),
              bytes.count == 36,
              let id = String(data: bytes, encoding: .utf8), UUID(uuidString: id) != nil else { return nil }
        return id
    }

    private func clearSavedJob() {
        guard let stored = savedJobID(),
              [submittedJobId, activeJobId, recoveryJobId, failedJob?.jobId].contains(stored) else { return }
        do {
            try FileManager.default.removeItem(at: pendingJobFile)
        } catch {
            appendLog("Could not clear the saved job ID: \(error.localizedDescription)")
        }
    }

    public func dismissFailedJob() {
        guard failedJob != nil else { return }
        clearSavedJob()
        failedJob = nil
    }

    private func startListening(client: IPCClient) async {
        guard notificationTask == nil else { return }
        let stream = await client.notifications()
        notificationTask = Task { [weak self] in
            for await note in stream {
                guard let self else { return }
                if activeJobId == note.jobId {
                    updateProgress(note)
                } else if jobStartID != nil {
                    if pendingProgress.count == 256 { pendingProgress.removeFirst() }
                    pendingProgress.append(note)
                }
            }
            guard let self, !Task.isCancelled else { return }
            if let jobId = activeJobId ?? submittedJobId {
                markJobForRecovery(jobId)
            }
            jobStartID = nil
            submittedJobId = nil
            pendingProgress.removeAll()
            notificationTask = nil
        }
    }

    private func handleJobRequestFailure(_ error: any Error) {
        p12Password = ""
        if recoveryJobId != nil { return }
        if let id = submittedJobId {
            switch error as? IPCClientError {
            case .disconnected, .writeFailed, .requestTimedOut, .invalidResponse, .none:
                markJobForRecovery(id)
                return
            default: break
            }
        }
        if let submittedJobId { agentFiles.remove(submittedJobId) }
        clearSavedJob()
        errorBanner = error.localizedDescription
        appendLog("Job request failed: \(error.localizedDescription)")
    }

    func markJobForRecovery(_ id: String) {
        progressMessage = ""
        recoveryJobId = id
        activeJobId = nil
        errorBanner = String(localized: "The daemon connection was lost. Reconnect to recover the job status.")
    }

    public func reconnectToJob() {
        guard recoveryTask == nil, let client, let id = recoveryJobId else { return }
        recoveryTask = Task { [weak self] in
            guard let self else { return }
            defer { recoveryTask = nil }
            do {
                _ = try await client.hello()
                while recoveryJobId == id && !Task.isCancelled {
                    let note = try await client.getJobStatus(id: id)
                    guard recoveryJobId == id else { return }
                    if note.terminal || note.stage != progressStage
                        || note.percent != progressPercent || note.message != progressMessage {
                        updateProgress(note)
                    }
                    if !note.terminal {
                        errorBanner = nil
                        try await Task.sleep(for: .seconds(2))
                    }
                }
            } catch IPCClientError.remoteFailure(_, let details) where details.code == "JOB_NOT_FOUND" {
                agentFiles.remove(id)
                clearSavedJob()
                recoveryJobId = nil
                canCheckInstallation = true
                errorBanner = String(localized: "No status is available for this job. Check the device before retrying.")
            } catch {
                if !Task.isCancelled { errorBanner = error.localizedDescription }
            }
        }
    }

    public func verifyInstallationOnDevice() async {
        await refreshAll()
        await loadInstalledDeviceApps()
        canCheckInstallation = false
    }

    /// The current job step in the app's language. The daemon's own text is
    /// kept in the log.
    public var localizedProgress: String {
        QLStageText.activity(for: progressStage) ?? redactDiagnostic(progressMessage)
    }

    private func updateProgress(_ note: JobProgressNotification) {
        progressStage = note.stage
        progressPercent = note.percent
        progressMessage = note.message
        guard deliveringJobId != note.jobId else { return }
        appendLog("[\(note.stage)] \(note.percent)% — \(note.message)")
        guard note.terminal else { return }
        let files = agentFiles
        guard note.stage == "completed", let destination = files.exportDestination(for: note.jobId) else {
            Task.detached(priority: .utility) { files.remove(note.jobId) }
            finish(note)
            return
        }
        deliver(note, to: destination)
    }

    func finish(_ note: JobProgressNotification, export: URL? = nil) {
        if note.stage != "failed" { clearSavedJob() }
        if note.stage == "failed" {
            // Retain the job ID until the notice is dismissed or another job is submitted.
            failedJob = note
            errorBanner = nil
        } else if ["installed_with_warning", "refresh_incomplete", "outcome_unknown", "interrupted"]
            .contains(note.stage) {
            errorBanner = QLStageText.describeOutcome(stage: note.stage, detail: note.message)
        } else {
            errorBanner = nil
            finishedJob = finishedNotice(for: note, export: export)
        }
        canCheckInstallation = ["outcome_unknown", "interrupted"].contains(note.stage)
        submittedJobId = nil
        activeJobId = nil
        recoveryJobId = nil
        p12Password = ""
        if ["completed", "installed_with_warning", "refresh_incomplete"].contains(note.stage) {
            Task {
                await refreshAll()
                await loadInstalledDeviceApps()
            }
        } else if note.stage == "outcome_unknown" {
            // The app is now marked as unconfirmed, which the review section warns about.
            Task { await refreshAll() }
        }
    }
}
