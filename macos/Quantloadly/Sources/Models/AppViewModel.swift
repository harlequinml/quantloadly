import AppKit
import Darwin
import Foundation
import Observation
import os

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
    case adHoc, appleID, pkcs12
    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .adHoc: return String(localized: "Ad-hoc")
        case .appleID: return "Apple ID"
        case .pkcs12: return String(localized: ".p12 certificate")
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
    var settingsRevision: UInt64 = 0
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
    var appGroupList = ""
    public var customBundleId: String = ""
    public var enableFileSharing: Bool = false
    public var removeDeviceLimitations: Bool = false
    public var removedPluginPaths: Set<String> = []
    public var infoPlistEntries: [InfoPlistEntry] = []
    public var tweakPaths: [String] = []
    public var hookingRuntime: String = "ElleKit"
    public var hookingRuntimePath: String = UserDefaults.standard.string(forKey: "ql.hookingRuntimePath") ?? ""
    public var p12Path: String = "" {
        didSet {
            if p12Path.isEmpty { p12Password = "" }
        }
    }
    public var p12Password: String = ""
    public var reuseDevelopmentP12 = false
    public var mobileprovisionPath: String = ""

    // Certificates
    public var developmentCertificates: [DevelopmentCertificateDTO] = []
    public var isLoadingCertificates = false
    var certificateOwner: (account: String, team: String?)?
    public var showCertificateManagerSheet = false

    // Job & Logs
    public internal(set) var activeJobId: String?
    public internal(set) var recoveryJobId: String?
    public internal(set) var failedJob: JobProgressNotification?
    /// Shown until it is dismissed, another job starts or another IPA is opened.
    public internal(set) var finishedJob: FinishedJob?
    var submittedOutcome: FinishedJob?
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
    var inspectionID = UUID()
    var jobStartID: UUID?
    var pendingProgress: [JobProgressNotification] = []
    var notificationTask: Task<Void, Never>?
    var recoveryTask: Task<Void, Never>?
    var submittedJobId: String?
    let pendingJobFile: URL
    private var usesStdio = false
    private var hasBootstrapped: Bool = false
    var knownDeviceNames: [String: String] = UserDefaults.standard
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
        if let launchdSocket = Self.resolveLaunchdSocketPath(),
           FileManager.default.fileExists(atPath: launchdSocket) {
            self.client = IPCClient(mode: .unixSocket(path: launchdSocket))
        } else if FileManager.default.fileExists(atPath: sockPath) {
            self.client = IPCClient(mode: .unixSocket(path: sockPath))
        } else {
            self.client = IPCClient(mode: .stdio(executablePath: daemonBin))
            usesStdio = true
        }
    }

    private static func resolveLaunchdSocketPath() -> String? {
        guard Bundle.main.bundleIdentifier == "com.quantloadly.app" else { return nil }
        if let env = ProcessInfo.processInfo.environment["QUANTLOADLY_LAUNCHD_SOCKET"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !env.isEmpty {
            return env
        }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = ["getenv", "QUANTLOADLY_LAUNCHD_SOCKET"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            return nil
        }
        let pid = process.processIdentifier
        let finished = OSAllocatedUnfairLock(initialState: false)
        let semaphore = DispatchSemaphore(value: 0)
        DispatchQueue.global(qos: .utility).async {
            if semaphore.wait(timeout: .now() + .seconds(2)) == .timedOut {
                let alreadyDone = finished.withLock { $0 }
                if !alreadyDone && pid > 0 {
                    Darwin.kill(pid, SIGTERM)
                }
            }
        }
        let data = (try? pipe.fileHandleForReading.readToEnd()) ?? Data()
        finished.withLock { $0 = true }
        semaphore.signal()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { return nil }
        let value = String(bytes: data, encoding: .utf8)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return (value?.isEmpty == false) ? value : nil
    }

    public func bootstrap() async {
        guard let client else { return }
        let firstLaunch = !hasBootstrapped
        if !hasBootstrapped {
            do {
                let hello = try await client.hello()
                supportsDeviceWatch = hello.supportsInstallIdentity == true
                usesStdio = hello.transport == "stdio"
                // After an update the previous daemon may still be running. Keep it only
                // while it may own a job that this launch has to recover.
                let outdated = savedJobID() == nil
                    && Self.isAnotherRelease(hello.version)
                if hello.transport != "stdio"
                    && (outdated || hello.supportsJobStatus != true
                        || hello.supportsAnisetteServerLists != true || !supportsDeviceWatch) {
                    await client.disconnect()
                    try await connectBundledDaemon()
                }
            } catch is CancellationError {
                return
            } catch IPCClientError.protocolVersionMismatch(let version) {
                self.client = nil
                errorBanner = IPCClientError.protocolVersionMismatch(version).localizedDescription
                return
            } catch {
                await client.disconnect()
                do {
                    try await connectBundledDaemon()
                } catch {
                    errorBanner = error.localizedDescription
                    return
                }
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
            settingsRevision &+= 1
            self.isPrivacyMode = loadedSettings.privacyMode
            // Settings establish privacy mode before any other data becomes visible.
            async let discovery: Void = updateDeviceList(client)
            async let accountList = client.listAccounts()
            async let appList = client.inventory()
            async let profile = client.getProfileStatus()
            await discovery
            self.accounts = try await accountList
            if !accounts.contains(where: { $0.appleId == selectedAppleId }) {
                selectedAppleId = accounts.first?.appleId
            }
            let inventory = try await appList
            if !cachedIcons.isEmpty {
                let liveIDs = Set(inventory.apps.map { $0.originalBundleId ?? $0.signedBundleId })
                let previous = Dictionary(managedApps.map { ($0.id, $0.lastRefreshedAt ?? "") },
                                          uniquingKeysWith: { _, latest in latest })
                let changed = Set(inventory.apps.compactMap { app -> String? in
                    guard previous[app.id] != (app.lastRefreshedAt ?? "") else { return nil }
                    return app.originalBundleId ?? app.signedBundleId
                })
                for key in Array(cachedIcons.keys) where !liveIDs.contains(key) || changed.contains(key) {
                    cachedIcons.removeValue(forKey: key)
                }
            }
            self.managedApps = inventory.apps
            self.installations = inventory.installations ?? []
            self.history = inventory.history ?? []
            self.profileStatus = try await profile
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
                default:
                    hint = String(
                        localized: "The iPhone device service is unavailable. Reconnect the device and confirm it appears in Finder."
                    )
                }
                deviceDiscoveryError = String(localized: "\(hint)\nDetails: \(error.message)")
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

}
