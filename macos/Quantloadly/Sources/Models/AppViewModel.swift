import AppKit
import Darwin
import Foundation
import Observation

public enum SigningModeUI: String, CaseIterable, Identifiable, Sendable {
    case appleIdSideload = "apple_id_sideload"
    case normalInstall = "normal_install"
    case adHocSign = "ad_hoc_sign"
    case pkcs12
    case exportIpa = "export_ipa"

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .appleIdSideload: return "Apple ID sideload"
        case .normalInstall: return "Normal install"
        case .adHocSign: return "Ad-hoc sign"
        case .pkcs12: return ".p12 + provisioning profile"
        case .exportIpa: return "Export IPA"
        }
    }
}

public enum ExportSigning: String, CaseIterable, Identifiable {
    case adHoc = "Ad-hoc"
    case appleID = "Apple ID"
    case pkcs12 = ".p12 certificate"
    public var id: String { rawValue }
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
    public var exportSigning: ExportSigning = .adHoc
    public var autoRefresh: Bool = true
    public var isPrivacyMode: Bool = false

    public var selectedIPAPath: String?
    public var preflight: PreflightReportDTO?
    public var currentAppIcon: NSImage?
    public var cachedIcons: [String: NSImage] = [:]
    public var devices: [DeviceSummaryDTO] = []
    public var selectedDeviceUDID: String?
    public var accounts: [AccountRecordDTO] = []
    public var selectedAppleId: String? {
        didSet {
            if oldValue != selectedAppleId {
                developerTeams = []
                selectedTeamID = nil
            }
        }
    }
    public var developerTeams: [DeveloperTeamDTO] = []
    public var selectedTeamID: String?
    public var deviceDiscoveryError: String?
    public var lastDeviceCheck: Date?
    public var managedApps: [ManagedAppDTO] = []
    public var installedDeviceApps: [InstalledAppDTO] = []
    public var isLoadingDeviceApps: Bool = false
    public var settings: AppSettingsDTO = AppSettingsDTO()
    public var profileStatus: ProfileStatusDTO?
    public var pending2FASessionId: String?
    public var pending2FAMethod: String = "trusted_device"
    public var trustedPhones: [TrustedPhoneDTO] = []
    public var selectedPhoneId: Int?
    public var selectedPhoneMode: String = "sms"
    public var smsStatusMessage: String?
    public var authError: String?
    public var isAuthenticating: Bool = false

    // Advanced options (§7.4)
    public var customName: String = ""
    public var customVersion: String = ""
    public var customBundleId: String = ""
    public var enableFileSharing: Bool = false
    public var removeDeviceLimitations: Bool = false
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
    public internal(set) var activeJobId: String?
    public internal(set) var recoveryJobId: String?
    public internal(set) var failedJob: JobProgressNotification?
    public var recoveredJobResult: String?
    public internal(set) var canCheckInstallation = false
    public var progressStage: String = ""
    public var progressPercent: Int = 0
    public var progressMessage: String = ""
    public var errorBanner: String?
    public var installLogs: [String] = [] {
        didSet { redactedInstallLogs = nil }
    }
    public var showLogConsole: Bool = false
    @ObservationIgnored private var redactedInstallLogs: [String]?

    // URL scheme confirmation (§7.5)

    var client: IPCClient?
    private let daemonBin: String
    private var inspectionID = UUID()
    var jobStartID: UUID?
    var pendingProgress: [JobProgressNotification] = []
    var notificationTask: Task<Void, Never>?
    var recoveryTask: Task<Void, Never>?
    var submittedJobId: String?
    let pendingJobFile: URL
    private var usesStdio = false
    private var hasBootstrapped: Bool = false
    private var knownDeviceNames: [String: String] = UserDefaults.standard
        .dictionary(forKey: "ql.knownDeviceNames") as? [String: String] ?? [:]

    public var hasConnectedIOSDevice: Bool {
        devices.contains { $0.connection != "local_mac" }
    }

    var shouldConfirmQuit: Bool {
        usesStdio && (activeJobId != nil || submittedJobId != nil)
    }

    var isJobBusy: Bool { jobStartID != nil || activeJobId != nil || recoveryJobId != nil }

    public var connectedIOSDeviceName: String? {
        devices.first(where: { $0.connection != "local_mac" })?.name
    }

    public func isDeviceConnected(_ udid: String) -> Bool {
        devices.contains { $0.udid == udid && $0.connection != "local_mac" }
    }

    public init(pendingJobFile: URL? = nil) {
        self.pendingJobFile = pendingJobFile ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/Quantloadly/gui-pending-job")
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
            usesStdio = true
        }
    }

    public func bootstrap() async {
        guard let client else { return }
        let firstLaunch = !hasBootstrapped
        if !hasBootstrapped {
            do {
                let hello = try await client.hello()
                usesStdio = hello.transport == "stdio"
                if hello.transport != "stdio"
                    && (hello.supportsJobStatus != true || hello.supportsAnisetteServerLists != true) {
                    await client.disconnect()
                    try await connectBundledDaemon()
                }
            } catch IPCClientError.connectFailed {
                do {
                    try await connectBundledDaemon()
                } catch {
                    errorBanner = error.localizedDescription
                    return
                }
            } catch {
                if case IPCClientError.protocolVersionMismatch = error { self.client = nil }
                errorBanner = error.localizedDescription
                return
            }
            hasBootstrapped = true
        }
        if firstLaunch, let id = savedJobID() {
            markJobForRecovery(id)
        }
        await refreshAll()
        if firstLaunch, recoveryJobId != nil {
            reconnectToJob()
        }
    }

    private func connectBundledDaemon() async throws {
        let fallback = IPCClient(mode: .stdio(executablePath: daemonBin))
        _ = try await fallback.hello()
        self.client = fallback
        usesStdio = true
    }

    public func shutdown() {
        notificationTask?.cancel()
        notificationTask = nil
        recoveryTask?.cancel()
        recoveryTask = nil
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
            await updateDeviceList(client)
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

    private func updateDeviceList(_ client: IPCClient) async {
        do {
            let discovery = try await client.discoverDevices()
            let liveDevices = discovery.devices
            if let error = discovery.deviceError {
                let hint: String
                switch error.code {
                case "DEVICE_UNTRUSTED": hint = "Unlock the iPhone and confirm Trust This Computer."
                case "DEVICE_LOCKED": hint = "Unlock the device and refresh the device list."
                case "DEVICE_WIFI_ASLEEP": hint = "Wake the iPhone and check Wi-Fi or connect it by USB."
                default: hint = "The iPhone device service is unavailable. Reconnect the device and confirm it appears in Finder."
                }
                deviceDiscoveryError = "\(hint) \(error.message)"
            } else {
                deviceDiscoveryError = nil
                lastDeviceCheck = Date()
            }
            devices = liveDevices
            cacheDeviceNames(liveDevices)
            if !liveDevices.contains(where: { $0.udid == selectedDeviceUDID }) {
                selectedDeviceUDID = liveDevices.first(where: { $0.connection != "local_mac" })?.udid
            }
        } catch {
            deviceDiscoveryError = error.localizedDescription
            appendLog("Device discovery failed: \(error.localizedDescription)")
        }
    }

    public var usesAppleID: Bool {
        signingMode == .appleIdSideload || (signingMode == .exportIpa && exportSigned && exportSigning == .appleID)
    }

    public var signingSummary: String {
        if usesAppleID && reuseDevelopmentP12 { return "Apple ID with imported development key" }
        guard signingMode == .exportIpa else { return signingMode.label }
        return exportSigned ? "Export with \(exportSigning.rawValue) signing" : "Unsigned export"
    }

    public var anisetteProviderTitle: String {
        switch settings.anisetteMode {
        case "sidestore": return "SideStore"
        case "jkcoxson": return "jkcoxson"
        case "iloader": return "iLoader"
        default: return "Automatic"
        }
    }

    public var anisetteProviderHosts: String {
        let servers = settings.anisetteServerLists?[settings.anisetteMode] ?? []
        return servers.compactMap { URL(string: $0)?.host }.joined(separator: ", ")
    }

    public func allowRemoteAnisette() async {
        settings.remoteConsentAccepted = true
        if !(await saveSettings()) {
            settings.remoteConsentAccepted = false
            authError = errorBanner
        }
    }

    public func loadDeveloperTeams() async {
        guard let client, let account = selectedAppleId else { return }
        guard settings.remoteConsentAccepted else {
            errorBanner = "Allow Remote Anisette in Settings to check Apple Developer teams"
            return
        }
        do {
            let teams = try await client.listDeveloperTeams(appleId: account)
            guard account == selectedAppleId else { return }
            developerTeams = teams
            if !teams.contains(where: { $0.id == selectedTeamID }) {
                selectedTeamID = teams.count == 1 ? teams.first?.id : nil
            }
            if teams.isEmpty { errorBanner = "No Apple Developer team is available for this account" }
        } catch {
            guard account == selectedAppleId else { return }
            developerTeams = []
            selectedTeamID = nil
            errorBanner = error.localizedDescription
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
            let appIDsText = report.appIdsRequired == 1 ? "1 App ID" : "\(report.appIdsRequired) App IDs"
            appendLog("Inspected \(report.displayName) (\(report.bundleId)) — \(appIDsText) required")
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

    @discardableResult
    public func saveSettings() async -> Bool {
        guard let client else { return false }
        settings.privacyMode = isPrivacyMode
        do {
            try await client.setSettings(settings)
        } catch {
            errorBanner = error.localizedDescription
            return false
        }
        DistributedNotificationCenter.default().postNotificationName(
            Notification.Name("com.quantloadly.app.menuBarIconChanged"),
            object: nil,
            userInfo: nil,
            deliverImmediately: true
        )
        return true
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

    public func removeAccount(_ appleId: String, keepSigningKeys: Bool) async {
        guard let client, !isJobBusy else { return }
        do {
            try await client.removeAccount(appleId: appleId, keepSigningKeys: keepSigningKeys)
            accounts.removeAll { $0.appleId == appleId }
            if selectedAppleId == appleId { selectedAppleId = accounts.first?.appleId }
            await refreshAll()
        } catch {
            errorBanner = error.localizedDescription
        }
    }

    public func checkAnisetteServer() async -> String {
        guard let client else { return "Daemon unavailable" }
        do {
            let url = try await client.checkAnisetteServer()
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

    public func redact(_ text: String) -> String {
        guard isPrivacyMode else { return text }
        if text.contains("@") {
            let parts = text.split(separator: "@", maxSplits: 1)
            let prefix = parts.first.map { String($0.prefix(2)) } ?? ""
            let domain = parts.count > 1 ? String(parts[1]) : ""
            return "\(prefix)***@\(domain)"
        }
        if text.count > 12 {
            return "\(text.prefix(4))…\(text.suffix(4))"
        }
        return "••••••"
    }

    public func redactDeviceName(
        _ name: String,
        productType: String? = nil,
        connection: String? = nil
    ) -> String {
        guard isPrivacyMode else { return name }
        if connection == "local_mac" { return "This Mac" }
        let isIPad = productType?.localizedCaseInsensitiveContains("ipad") == true
            || name.localizedCaseInsensitiveContains("ipad")
        return isIPad ? "iPad" : "iPhone"
    }

    public func redactTeamName(_ name: String, isPaid: Bool) -> String {
        guard isPrivacyMode else { return name }
        return isPaid ? "Apple Developer team" : "Personal team"
    }

    public func redactPath(_ path: String) -> String {
        guard isPrivacyMode, !path.isEmpty else { return path }
        let ext = URL(fileURLWithPath: path).pathExtension
        return ext.isEmpty ? "••••••" : "••••.\(ext)"
    }

    public func redactDiagnostic(_ text: String) -> String {
        guard isPrivacyMode else { return text }
        return Self.redactSensitiveDiagnostic(text)
    }

    private static let diagnosticRedactionPatterns = [
        #"(?i)[\w.+%'-]+@[a-z0-9.-]+\.[a-z]{2,}"#,
        #"(?i)\b(?:[0-9a-f]{8}-[0-9a-f]{16}|[0-9a-f]{40})\b"#,
        #"(?i)\b(?:password|token|scnt|x-apple-id-session-id)\s*[:=]\s*\S+"#,
        #"(?i)/(?:Users|private/var/folders)/[^\s\"']+"#
    ].compactMap { try? NSRegularExpression(pattern: $0) }

    private static func redactSensitiveDiagnostic(_ text: String) -> String {
        diagnosticRedactionPatterns.reduce(text) { result, pattern in
            pattern.stringByReplacingMatches(
                in: result, range: NSRange(result.startIndex..., in: result), withTemplate: "[redacted]"
            )
        }
    }

    var visibleInstallLogs: [String] {
        let logs = installLogs
        guard isPrivacyMode else { return logs }
        if let redactedInstallLogs { return redactedInstallLogs }
        let redacted = logs.map(Self.redactSensitiveDiagnostic)
        redactedInstallLogs = redacted
        return redacted
    }

    public func appendLog(_ line: String) {
        // Keep the rendered history in step with appends and trimming. Other edits
        // to installLogs invalidate it through the property observer.
        var redacted = isPrivacyMode ? redactedInstallLogs : nil
        if installLogs.count >= 1_000 {
            installLogs.removeFirst(100)
            redacted?.removeFirst(100)
        }
        let message = redactDiagnostic(String(line.prefix(4_096)))
        let entry = "[\(Date().formatted(date: .omitted, time: .standard))] \(message)"
        redacted?.append(Self.redactSensitiveDiagnostic(entry))
        installLogs.append(entry)
        redactedInstallLogs = redacted
    }
}
