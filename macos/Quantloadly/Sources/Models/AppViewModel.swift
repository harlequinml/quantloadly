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
        case .appleIdSideload: return String(localized: "Apple ID sideload")
        case .normalInstall: return String(localized: "Normal install")
        case .adHocSign: return String(localized: "Ad-hoc sign")
        case .pkcs12: return String(localized: ".p12 + provisioning profile")
        case .exportIpa: return String(localized: "Export IPA")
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
    public var installations: [InstallationDTO] = []
    public var history: [InstallHistoryDTO] = []
    public var pluginProfiles: [String: String] = [:]
    var previousEdits: PackageEdits?
    var showReuseEdits = false
    var navigateToInstall = false
    var reauthenticate: String?
    var supportsDeviceWatch = false
    var deviceTask: Task<Void, Never>?
    private var discoveryID = UUID()
    var installedAppsID = UUID()
    public var managedApps: [ManagedAppDTO] = []
    public var installedDeviceApps: [InstalledAppDTO] = []
    public var isLoadingDeviceApps: Bool = false
    var settingsLoaded = false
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
    @ObservationIgnored var redactedInstallLogs: [String]?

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
                supportsDeviceWatch = hello.supportsInstallIdentity == true
                usesStdio = hello.transport == "stdio"
                if hello.transport != "stdio"
                    && (hello.supportsJobStatus != true || hello.supportsAnisetteServerLists != true || !supportsDeviceWatch) {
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
        supportsDeviceWatch = try await fallback.hello().supportsInstallIdentity == true
        self.client = fallback
        usesStdio = true
    }

    public func shutdown() {
        deviceTask?.cancel()
        deviceTask = nil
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
            settingsLoaded = true
            self.isPrivacyMode = loadedSettings.privacyMode
            await updateDeviceList(client)
            self.accounts = try await client.listAccounts()
            if !accounts.contains(where: { $0.appleId == selectedAppleId }) {
                selectedAppleId = accounts.first?.appleId
            }
            let inventory = try await client.inventory()
            self.managedApps = inventory.apps
            self.installations = inventory.installations ?? []
            self.history = inventory.history ?? []
            self.profileStatus = try await client.getProfileStatus()
        } catch {
            appendLog("Daemon sync warning: \(error.localizedDescription)")
        }
    }

    func updateDeviceList(_ client: IPCClient) async {
        let request = UUID()
        discoveryID = request
        do {
            let discovery = try await client.discoverDevices()
            guard request == discoveryID else { return }
            let liveDevices = discovery.devices
            if let error = discovery.deviceError {
                let hint: String
                switch error.code {
                case "DEVICE_UNTRUSTED": hint = String(localized: "Unlock the iPhone and confirm Trust This Computer.")
                case "DEVICE_LOCKED": hint = String(localized: "Unlock the device and refresh the device list.")
                case "DEVICE_WIFI_ASLEEP": hint = String(localized: "Wake the iPhone and check Wi-Fi or connect it by USB.")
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
            guard request == discoveryID else { return }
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
            errorBanner = String(localized: "Allow Remote Anisette in Settings to check Apple Developer teams")
            return
        }
        do {
            let teams = try await client.listDeveloperTeams(appleId: account)
            guard account == selectedAppleId else { return }
            developerTeams = teams
            if !teams.contains(where: { $0.id == selectedTeamID }) {
                selectedTeamID = teams.count == 1 ? teams.first?.id : nil
            }
            if let old = updateIdentity?.teamId, teams.contains(where: { $0.id == old }) { selectedTeamID = old }
            if teams.isEmpty { errorBanner = String(localized: "No Apple Developer team is available for this account") }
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

    func clearIPASelection() {
        inspectionID = UUID()
        clearPackageEdits()
        selectedIPAPath = nil
        preflight = nil
        currentAppIcon = nil
    }

    public func inspectIPA(url: URL, replacing app: ManagedAppDTO? = nil) async {
        guard let client else { return }
        let requestID = UUID()
        inspectionID = requestID
        clearPackageEdits()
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
            if let app {
                guard report.bundleId == (app.originalBundleId ?? app.signedBundleId) else {
                    errorBanner = String(localized: "Choose an IPA with the same original Bundle ID.")
                    selectedIPAPath = nil
                    return
                }
                selectedDeviceUDID = app.deviceUdid
                signingMode = .appleIdSideload
                selectedAppleId = app.appleId
                autoRefresh = true
                navigateToInstall = true
            }
            self.preflight = report
            showReuseEdits = previousEdits?.source == report.bundleId
            if !showReuseEdits { previousEdits = nil }
            if let team = updateIdentity?.teamId, developerTeams.contains(where: { $0.id == team }) {
                selectedTeamID = team
            }
            if let b64 = report.iconBase64,
               let data = Data(base64Encoded: b64),
               let img = NSImage(data: data) {
                self.currentAppIcon = img
                self.cachedIcons[report.bundleId] = img
            }
            appendLog("Inspected \(report.displayName) (\(report.bundleId))")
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
}
