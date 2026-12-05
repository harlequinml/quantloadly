import AppKit
import Darwin
import Foundation
import Observation

public enum SigningModeUI: String, CaseIterable, Identifiable, Sendable {
    case appleIdSideload = "apple_id_sideload"
    case normalInstall = "normal_install"
    case adHocSign = "ad_hoc_sign"
    case exportIpa = "export_ipa"

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .appleIdSideload: return "Apple ID Sideload"
        case .normalInstall: return "Normal Install"
        case .adHocSign: return "Ad-hoc sign"
        case .exportIpa: return "Export IPA"
        }
    }
}

public struct InfoPlistEntry: Identifiable, Sendable, Equatable {
    public let id = UUID()
    public var key: String
    public var valueType: String
    public var value: String
}

@MainActor
@Observable
public final class AppViewModel {
    // Signing mode intentionally resets to Apple ID Sideload on every GUI launch (§4.1 / §7.3)
    public var signingMode: SigningModeUI = .appleIdSideload
    public var exportSigned: Bool = false
    public var useAppleIDForExport = false
    public var autoRefresh: Bool = true
    public var isPrivacyMode: Bool = false

    public var selectedIPAPath: String?
    public var preflight: PreflightReportDTO?
    public var currentAppIcon: NSImage?
    public var cachedIcons: [String: NSImage] = [:]
    public var devices: [DeviceSummaryDTO] = []
    public var selectedDeviceUDID: String?
    public var accounts: [AccountRecordDTO] = []
    public var selectedAppleId: String?
    public var managedApps: [ManagedAppDTO] = []
    public var installedDeviceApps: [InstalledAppDTO] = []
    public var isLoadingDeviceApps: Bool = false
    public var settings: AppSettingsDTO = AppSettingsDTO()
    public var profileStatus: ProfileStatusDTO?
    public var pending2FASessionId: String?
    public var pending2FAMethod: String = "trusted_device"
    public var trustedPhones: [TrustedPhoneDTO] = []
    public var selectedPhoneId: Int?
    public var smsStatusMessage: String?
    public var authError: String?
    public var isAuthenticating: Bool = false

    // Advanced options (§7.4)
    public var customName: String = ""
    public var customVersion: String = ""
    public var customBundleId: String = ""
    public var enableFileSharing: Bool = false
    public var removeDeviceLimitations: Bool = false
    public var supportOlderIOS: Bool = false
    public var removedPluginPaths: Set<String> = []
    public var infoPlistEntries: [InfoPlistEntry] = []
    public var tweakPaths: [String] = []
    public var hookingRuntime: String = "ElleKit"
    public var hookingRuntimePath: String = UserDefaults.standard.string(forKey: "ql.hookingRuntimePath") ?? ""
    public var p12Path: String = ""
    public var p12Password: String = ""
    public var reuseDevelopmentP12 = false
    public var mobileprovisionPath: String = ""

    // Job & Logs
    public var activeJobId: String?
    public var progressStage: String = ""
    public var progressPercent: Int = 0
    public var progressMessage: String = ""
    public var errorBanner: String?
    public var installLogs: [String] = []
    public var showLogConsole: Bool = false

    // URL scheme confirmation (§7.5)

    private var client: IPCClient?
    private let daemonBin: String
    private var inspectionID = UUID()
    private var jobStartID: UUID?
    private var pendingProgress: [JobProgressNotification] = []
    private var notificationTask: Task<Void, Never>?
    private var hasBootstrapped: Bool = false
    private var knownDeviceNames: [String: String] = UserDefaults.standard
        .dictionary(forKey: "ql.knownDeviceNames") as? [String: String] ?? [:]

    public var hasConnectedIOSDevice: Bool {
        devices.contains { $0.connection != "local_mac" }
    }

    public var connectedIOSDeviceName: String? {
        devices.first(where: { $0.connection != "local_mac" })?.name
    }

    public func isDeviceConnected(_ udid: String) -> Bool {
        devices.contains { $0.udid == udid && $0.connection != "local_mac" }
    }

    public init() {
        daemonBin = Bundle.main.executableURL?
            .deletingLastPathComponent()
            .appendingPathComponent("quantloadlyd")
            .path ?? "/usr/local/bin/quantloadlyd"
        let sockPath = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/Quantloadly/run/d.sock")
            .path
        if FileManager.default.fileExists(atPath: sockPath) {
            self.client = IPCClient(mode: .unixSocket(path: sockPath))
        } else {
            self.client = IPCClient(mode: .stdio(executablePath: daemonBin))
        }
    }

    public func bootstrap() async {
        guard let client else { return }
        if !hasBootstrapped {
            hasBootstrapped = true
            do {
                _ = try await client.hello()
            } catch IPCClientError.connectFailed {
                let fallback = IPCClient(mode: .stdio(executablePath: daemonBin))
                do {
                    _ = try await fallback.hello()
                    self.client = fallback
                } catch {
                    errorBanner = error.localizedDescription
                    return
                }
            } catch {
                if case IPCClientError.protocolVersionMismatch = error { self.client = nil }
                errorBanner = error.localizedDescription
                return
            }
        }
        await refreshAll()
    }

    public func shutdown() {
        notificationTask?.cancel()
        notificationTask = nil
        client?.terminateChildSynchronously()
    }

    private func cacheDeviceNames(_ list: [DeviceSummaryDTO]) {
        var changed = false
        for dev in list where dev.connection != "local_mac" {
            if knownDeviceNames[dev.udid] != dev.name {
                knownDeviceNames[dev.udid] = dev.name
                changed = true
            }
        }
        if changed {
            UserDefaults.standard.set(knownDeviceNames, forKey: "ql.knownDeviceNames")
        }
    }

    public func refreshAll() async {
        guard let client else { return }
        do {
            let loadedSettings: AppSettingsDTO
            do {
                loadedSettings = try await client.getSettings()
            } catch {
                errorBanner = error.localizedDescription
                appendLog("Settings unavailable: \(error.localizedDescription)")
                return
            }
            self.settings = loadedSettings
            self.isPrivacyMode = loadedSettings.privacyMode
            let liveDevices = try await client.listDevices()
            self.devices = liveDevices
            cacheDeviceNames(liveDevices)
            let iosDevice = liveDevices.first(where: { $0.connection != "local_mac" })
            if let current = selectedDeviceUDID, liveDevices.contains(where: { $0.udid == current }) {
                // Keep user's explicit selection (including Local Mac if chosen manually)
            } else {
                selectedDeviceUDID = iosDevice?.udid
            }
            self.accounts = try await client.listAccounts()
            if !accounts.contains(where: { $0.appleId == selectedAppleId }) {
                selectedAppleId = accounts.first?.appleId
            }
            self.managedApps = try await client.listManagedApps()
            self.profileStatus = try await client.getProfileStatus()
        } catch {
            appendLog("Daemon sync warning: \(error.localizedDescription)")
        }
    }

    public func deviceDisplayName(for udid: String) -> String {
        if let dev = devices.first(where: { $0.udid == udid }) {
            return dev.name
        }
        if let cached = knownDeviceNames[udid] {
            return cached
        }
        return "iPhone"
    }

    public func iconForApp(bundleId: String) -> NSImage? {
        if let img = cachedIcons[bundleId] {
            return img
        }
        let sanitized = bundleId.map { ch -> Character in
            (ch.isASCII && (ch.isLetter || ch.isNumber || ch == "." || ch == "-" || ch == "_")) ? ch : "_"
        }
        let path = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/Quantloadly/icons/\(String(sanitized)).png")
        if let data = try? Data(contentsOf: path), let img = NSImage(data: data) {
            cachedIcons[bundleId] = img
            return img
        }
        return nil
    }

    public func inspectIPA(url: URL) async {
        guard let client else { return }
        let requestID = UUID()
        inspectionID = requestID
        selectedIPAPath = url.path
        preflight = nil
        removedPluginPaths = []
        currentAppIcon = nil
        errorBanner = nil
        do {
            let report = try await client.inspectIPA(
                path: url.path,
                ignorePreflight: settings.ignorePreflightErrors
            )
            guard inspectionID == requestID else { return }
            self.preflight = report
            if let b64 = report.iconBase64,
               let data = Data(base64Encoded: b64),
               let img = NSImage(data: data) {
                self.currentAppIcon = img
                self.cachedIcons[report.bundleId] = img
            }
            appendLog("Inspected \(report.displayName) (\(report.bundleId)) — \(report.appIdsRequired) App IDs required")
        } catch {
            guard inspectionID == requestID else { return }
            self.errorBanner = error.localizedDescription
            appendLog("IPA inspection failed: \(error.localizedDescription)")
        }
    }

    public func setHookingRuntimePath(_ path: String) {
        hookingRuntimePath = path
        if path.isEmpty {
            UserDefaults.standard.removeObject(forKey: "ql.hookingRuntimePath")
        } else {
            UserDefaults.standard.set(path, forKey: "ql.hookingRuntimePath")
        }
    }

    private func buildJobParams(ipaPath: String, exportPath: String?) -> [String: Any] {
        let selectedDevice = devices.first { $0.udid == selectedDeviceUDID }
        let isLocalMac = selectedDevice?.connection == "local_mac"

        var overrides: [String: Any] = [:]
        for entry in infoPlistEntries where !entry.key.isEmpty {
            switch entry.valueType {
            case "Bool": overrides[entry.key] = (entry.value.lowercased() == "true")
            case "Int": overrides[entry.key] = Int(entry.value) ?? 0
            default: overrides[entry.key] = entry.value
            }
        }

        let recipe: [String: Any] = [
            "custom_name": customName.isEmpty ? NSNull() : customName,
            "custom_version": customVersion.isEmpty ? NSNull() : customVersion,
            "custom_bundle_id": customBundleId.isEmpty ? NSNull() : customBundleId,
            "enable_file_sharing": enableFileSharing,
            "remove_device_limitations": removeDeviceLimitations,
            "support_older_ios": supportOlderIOS,
            "remove_all_plugins": false,
            "remove_plugins": Array(removedPluginPaths),
            "info_plist_overrides": overrides,
            "info_plist_removals": [String](),
            "inject_tweaks": tweakPaths,
            "hooking_runtime": hookingRuntime,
            "hooking_runtime_path": hookingRuntimePath.isEmpty ? NSNull() : hookingRuntimePath
        ]

        let export = signingMode == .exportIpa
        let useDevelopmentP12 = reuseDevelopmentP12
            && (signingMode == .appleIdSideload || (export && exportSigned && useAppleIDForExport))
        let exportAccount = exportSigned && useAppleIDForExport && (p12Path.isEmpty || useDevelopmentP12)
            ? selectedAppleId : nil
        let jobAccount = export ? exportAccount : selectedAppleId
        return [
            "ipa_path": ipaPath,
            "target_udid": (export ? nil : selectedDeviceUDID) ?? NSNull(),
            "install_on_local_mac": !export && isLocalMac,
            "signing_mode": signingMode.rawValue,
            "export_path": exportPath ?? NSNull(),
            "export_signed": exportSigned,
            "apple_id": jobAccount ?? NSNull(),
            "p12_path": p12Path.isEmpty ? NSNull() : p12Path,
            "p12_password": p12Password.isEmpty ? NSNull() : p12Password,
            "reuse_development_p12": useDevelopmentP12,
            "mobileprovision_path": mobileprovisionPath.isEmpty ? NSNull() : mobileprovisionPath,
            "custom_entitlements_path": NSNull(),
            "recipe": recipe,
            "auto_refresh": autoRefresh,
            "ignore_preflight_errors": settings.ignorePreflightErrors,
            "dynamic_upload": settings.dynamicUpload,
            "upload_chunk_mb": settings.uploadChunkMb
        ]
    }

    public func startJob() async {
        guard let client, let ipaPath = selectedIPAPath, preflight != nil,
              activeJobId == nil, jobStartID == nil else { return }
        let requestID = beginJob()
        defer { finishJobStart(requestID) }
        errorBanner = nil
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
        let params = buildJobParams(ipaPath: ipaPath, exportPath: exportPath)
        let paramsData: Data
        do {
            paramsData = try JSONSerialization.data(withJSONObject: params)
        } catch {
            self.errorBanner = error.localizedDescription
            appendLog("Job parameters could not be encoded: \(error.localizedDescription)")
            return
        }
        do {
            let jobId = try await client.startJob(paramsJSON: paramsData)
            guard jobStartID == requestID else { return }
            appendLog("Started job \(jobId) [\(signingMode.label)]")
            acceptJob(jobId)
        } catch {
            self.errorBanner = error.localizedDescription
            appendLog("Job failed to start: \(error.localizedDescription)")
        }
    }

    public func cancelActiveJob() async {
        guard let client, let jobId = activeJobId else { return }
        _ = try? await client.cancelJob(id: jobId)
        appendLog("Requested cancellation for job \(jobId)")
    }

    public func saveSettings() async {
        guard let client else { return }
        settings.privacyMode = isPrivacyMode
        do {
            try await client.setSettings(settings)
        } catch {
            errorBanner = error.localizedDescription
            return
        }
        DistributedNotificationCenter.default().postNotificationName(
            Notification.Name("com.quantloadly.app.menuBarIconChanged"),
            object: nil,
            userInfo: nil,
            deliverImmediately: true
        )
    }

    public func addAccount(appleId: String, isPaid: Bool) async {
        guard let client, !appleId.isEmpty else { return }
        let rec = AccountRecordDTO(
            appleId: appleId,
            teamId: nil,
            teamName: nil,
            isPaid: isPaid,
            anisetteOrigin: "mac",
            cachedAppIdsRemaining: isPaid ? nil : 10
        )
        try? await client.addAccount(rec)
        await refreshAll()
    }

    public func triggerRefreshNow(force: Bool = false, automatic: Bool = false) async {
        guard let client, activeJobId == nil, jobStartID == nil else { return }
        let requestID = beginJob()
        defer { finishJobStart(requestID) }
        await startListening(client: client)
        do {
            let res = try await client.triggerRefreshNow(force: force)
            guard jobStartID == requestID else { return }
            if res.started == true {
                if let jid = res.jobId {
                    acceptJob(jid)
                }
                appendLog("Auto-Refresh started for \(res.dueCount) app(s)")
            } else if !automatic {
                appendLog("Background refresh check: \(res.dueCount) app(s) due")
            }
        } catch {
            if !automatic {
                errorBanner = error.localizedDescription
            }
            appendLog("Auto-Refresh failed: \(error.localizedDescription)")
        }
    }

    public func removeSelectedAccount() async {
        guard let client, let appleId = selectedAppleId else { return }
        try? await client.removeAccount(appleId: appleId)
        selectedAppleId = nil
        await refreshAll()
    }

    public func checkAnisetteServer(_ url: String) async -> String {
        guard let client else { return "Daemon unavailable" }
        do {
            _ = try await client.checkAnisetteServer(url: url)
            return "OK (\(url))"
        } catch {
            return "Failed: \(error.localizedDescription)"
        }
    }

    public func resetAnisette() async {
        guard let client else { return }
        try? await client.resetAnisette()
        await refreshAll()
        appendLog("Anisette state reset")
    }

    public func exportPairingForSelectedDevice() async {
        guard let client, let udid = selectedDeviceUDID else { return }
        let warning = NSAlert()
        warning.messageText = "Export device pairing file?"
        warning.informativeText = "This file contains credentials that let another app connect as a trusted computer. Only share it with apps and people you trust."
        warning.addButton(withTitle: "Export")
        warning.addButton(withTitle: "Cancel")
        guard warning.runModal() == .alertFirstButtonReturn else { return }
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "pairing.mobiledevicepairing"
        guard panel.runModal() == .OK, let destination = panel.url else { return }

        do {
            let data = try await client.exportPairingFile(udid: udid, confirmed: true)
            try Self.writePairingFile(data, to: destination)
            appendLog("Exported pairing file to \(destination.lastPathComponent)")
        } catch {
            errorBanner = error.localizedDescription
        }
    }

    private static func writePairingFile(_ data: Data, to destination: URL) throws {
        let files = FileManager.default
        let directory = destination.deletingLastPathComponent().appendingPathComponent(".quantloadly-\(UUID())")
        try files.createDirectory(at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? files.removeItem(at: directory) }
        let staged = directory.appendingPathComponent("pairing")
        try data.write(to: staged, options: .withoutOverwriting)
        try files.setAttributes([.posixPermissions: 0o600], ofItemAtPath: staged.path)
        guard Darwin.rename(staged.path, destination.path) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
    }

    public func loadInstalledDeviceApps() async {
        guard let client, let udid = selectedDeviceUDID else {
            installedDeviceApps = []
            return
        }
        isLoadingDeviceApps = true
        defer { isLoadingDeviceApps = false }
        do {
            installedDeviceApps = try await client.listInstalledDeviceApps(udid: udid)
        } catch {
            installedDeviceApps = []
            appendLog("Failed listing device apps: \(error.localizedDescription)")
        }
    }

    public func toggleManagedAppAutoRefresh(id: String, enabled: Bool) async {
        guard let client else { return }
        try? await client.setAppAutoRefresh(id: id, enabled: enabled)
        await refreshAll()
    }

    public func removeManagedApp(id: String) async {
        guard let client else { return }
        try? await client.removeManagedApp(id: id)
        await refreshAll()
    }

    public func signInAppleID(
        email: String,
        password: String,
        savePassword: Bool,
        preferSms: Bool = false
    ) async -> Bool {
        guard let client else { return false }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.loginAppleID(
                appleId: email,
                password: password,
                savePassword: savePassword,
                preferSms: preferSms
            )
            if res.status == "needs_2fa", let sid = res.sessionId {
                pending2FASessionId = sid
                pending2FAMethod = res.method ?? (preferSms ? "sms" : "trusted_device")
                trustedPhones = res.trustedPhones ?? []
                selectedPhoneId = res.selectedPhoneId ?? res.trustedPhones?.first?.id
                smsStatusMessage = pending2FAMethod == "sms" ? "SMS verification code requested." : nil
                appendLog("2FA code required (\(pending2FAMethod)) for \(redact(email))")
                return false
            }
            cancel2FA()
            selectedAppleId = email
            await refreshAll()
            appendLog("Signed in as \(redact(email))")
            return true
        } catch {
            authError = error.localizedDescription
            appendLog("Apple ID sign-in failed: \(error.localizedDescription)")
            return false
        }
    }

    public func requestSMS2FA(phoneId: Int? = nil) async {
        guard !isAuthenticating, let client, let sid = pending2FASessionId else { return }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.requestAppleSMS2FA(sessionId: sid, phoneId: phoneId)
            pending2FAMethod = res.method ?? "sms"
            if let phones = res.trustedPhones, !phones.isEmpty {
                trustedPhones = phones
            }
            selectedPhoneId = res.selectedPhoneId ?? phoneId ?? trustedPhones.first?.id
            smsStatusMessage = "Verification code sent via SMS."
            appendLog("Requested SMS 2FA code")
        } catch {
            resetExpired2FA(error)
            authError = error.localizedDescription
            appendLog("SMS 2FA request failed: \(error.localizedDescription)")
        }
    }

    public func submit2FA(code: String) async -> Bool {
        guard !isAuthenticating, let client, let sid = pending2FASessionId else { return false }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.submitApple2FA(sessionId: sid, code: code)
            clear2FA()
            if let email = res.account?.appleId {
                selectedAppleId = email
            }
            await refreshAll()
            appendLog("2FA verified and signed in")
            return true
        } catch {
            resetExpired2FA(error)
            authError = error.localizedDescription
            appendLog("2FA verification failed: \(error.localizedDescription)")
            return false
        }
    }

    public func cancel2FA() {
        if let client, let sessionId = pending2FASessionId {
            Task {
                do {
                    try await client.cancelApple2FA(sessionId: sessionId)
                } catch {
                    appendLog("2FA cancellation failed: \(error.localizedDescription)")
                }
            }
        }
        clear2FA()
    }

    private func resetExpired2FA(_ error: Error) {
        if case IPCClientError.remoteFailure(_, let details) = error,
           details.code == "APPLE_SESSION_EXPIRED" {
            cancel2FA()
        }
    }

    private func clear2FA() {
        pending2FASessionId = nil
        pending2FAMethod = "trusted_device"
        trustedPhones = []
        selectedPhoneId = nil
        smsStatusMessage = nil
        authError = nil
    }

    public func redact(_ text: String) -> String {
        guard isPrivacyMode else { return text }
        if text.contains("@") {
            let parts = text.split(separator: "@", maxSplits: 1)
            let prefix = parts.first.map { String($0.prefix(2)) } ?? ""
            let domain = parts.count > 1 ? String(parts[1]) : ""
            return "\(prefix)***@\(domain)"
        }
        if text.count > 12 {
            return "\(text.prefix(4))...\(text.suffix(4))"
        }
        return "••••••"
    }

    public func redactDiagnostic(_ text: String) -> String {
        guard isPrivacyMode else { return text }
        var result = text
        let patterns = [
            #"(?i)[\w.+%'-]+@[a-z0-9.-]+\.[a-z]{2,}"#,
            #"(?i)\b(?:[0-9a-f]{8}-[0-9a-f]{16}|[0-9a-f]{40})\b"#,
            #"(?i)\b(?:password|token|scnt|x-apple-id-session-id)\s*[:=]\s*\S+"#,
            #"(?i)/(?:Users|private/var/folders)/[^\s\"']+"#
        ]
        for pattern in patterns {
            result = result.replacingOccurrences(of: pattern, with: "[redacted]", options: .regularExpression)
        }
        return result
    }

    public func appendLog(_ line: String) {
        if installLogs.count >= 1_000 {
            installLogs.removeFirst(100)
        }
        let message = redactDiagnostic(String(line.prefix(4_096)))
        installLogs.append("[\(Date().formatted(date: .omitted, time: .standard))] \(message)")
    }

    private func beginJob() -> UUID {
        let id = UUID()
        jobStartID = id
        return id
    }

    private func finishJobStart(_ id: UUID) {
        guard jobStartID == id else { return }
        jobStartID = nil
        pendingProgress.removeAll()
    }

    private func acceptJob(_ id: String) {
        activeJobId = id
        for note in pendingProgress where note.jobId == id {
            updateProgress(note)
        }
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
            if activeJobId != nil || jobStartID != nil {
                errorBanner = "The daemon disconnected. Check the device status before retrying."
            }
            activeJobId = nil
            jobStartID = nil
            pendingProgress.removeAll()
            notificationTask = nil
        }
    }

    private func updateProgress(_ note: JobProgressNotification) {
        progressStage = note.stage
        progressPercent = note.percent
        progressMessage = note.message
        appendLog("[\(note.stage)] \(note.percent)% — \(note.message)")
        guard note.terminal else { return }
        if note.stage == "failed" {
            errorBanner = note.message
        }
        activeJobId = nil
        p12Password = ""
        if note.stage == "completed" {
            Task {
                await refreshAll()
                await loadInstalledDeviceApps()
            }
        }
    }
}
