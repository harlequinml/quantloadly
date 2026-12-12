import Foundation

public struct DeviceSummaryDTO: Sendable, Decodable, Identifiable, Equatable, Hashable {
    public var id: String { udid }
    public let udid: String
    public let name: String
    public let productType: String?
    public let iosVersion: String?
    public let architecture: String?
    public let connection: String
    public let paired: Bool
    public let developerModeEnabled: Bool?

    enum CodingKeys: String, CodingKey {
        case udid, name, architecture, connection, paired
        case productType = "product_type"
        case iosVersion = "ios_version"
        case developerModeEnabled = "developer_mode_enabled"
    }
}

public struct PluginInfoDTO: Sendable, Decodable, Identifiable, Equatable {
    public var id: String { relativePath }
    public let name: String
    public let bundleId: String
    public let relativePath: String
    public let hasEmbeddedProfile: Bool?

    enum CodingKeys: String, CodingKey {
        case name
        case bundleId = "bundle_id"
        case relativePath = "relative_path"
        case hasEmbeddedProfile = "has_embedded_profile"
    }
}

public struct PreflightReportDTO: Sendable, Decodable, Equatable {
    public let bundleId: String
    public let displayName: String
    public let version: String
    public let minimumOsVersion: String?
    public let architectures: [String]
    public let hasArm64: Bool
    public let isEncrypted: Bool
    public let plugins: [PluginInfoDTO]
    public let appIdsRequired: Int
    public let warnings: [String]
    public let errors: [String]
    public let iconBase64: String?

    enum CodingKeys: String, CodingKey {
        case version, architectures, plugins, warnings, errors
        case bundleId = "bundle_id"
        case displayName = "display_name"
        case minimumOsVersion = "minimum_os_version"
        case hasArm64 = "has_arm64"
        case isEncrypted = "is_encrypted"
        case appIdsRequired = "app_ids_required"
        case iconBase64 = "icon_base64"
    }
}

public struct AccountRecordDTO: Sendable, Codable, Identifiable, Equatable, Hashable {
    public var id: String { appleId }
    public let appleId: String
    public let teamId: String?
    public let teamName: String?
    public let isPaid: Bool
    public let anisetteOrigin: String
    public let cachedAppIdsRemaining: Int?

    enum CodingKeys: String, CodingKey {
        case appleId = "apple_id"
        case teamId = "team_id"
        case teamName = "team_name"
        case isPaid = "is_paid"
        case anisetteOrigin = "anisette_origin"
        case cachedAppIdsRemaining = "cached_app_ids_remaining"
    }
}

public struct DeveloperTeamDTO: Sendable, Decodable, Identifiable, Equatable {
    public var id: String { teamId }
    public let teamId: String
    public let name: String
    public let isPaid: Bool

    enum CodingKeys: String, CodingKey {
        case teamId = "team_id"
        case name
        case isPaid = "is_paid"
    }
}

public struct ManagedAppDTO: Sendable, Decodable, Identifiable, Equatable {
    public let id: String
    public let deviceUdid: String
    public let appleId: String
    public let appName: String
    public let originalBundleId: String?
    public let signedBundleId: String
    public let profileExpiresAt: String
    public let effectiveExpiry: String?
    public let nextRefresh: String?
    public let cacheBytes: Int64?
    public var expiry: String { effectiveExpiry ?? profileExpiresAt }
    public let lastRefreshedAt: String?
    public let lastError: String?
    public let autoRefresh: Bool
    public let status: String

    enum CodingKeys: String, CodingKey {
        case id, status
        case deviceUdid = "device_udid"
        case appleId = "apple_id"
        case appName = "app_name"
        case originalBundleId = "original_bundle_id"
        case signedBundleId = "signed_bundle_id"
        case effectiveExpiry = "effective_expiry"
        case nextRefresh = "next_refresh"
        case cacheBytes = "cache_bytes"
        case profileExpiresAt = "profile_expires_at"
        case lastRefreshedAt = "last_refreshed_at"
        case lastError = "last_error"
        case autoRefresh = "auto_refresh"
    }
}

public struct AppSettingsDTO: Sendable, Codable, Equatable {
    public var anisetteMode: String
    public var remoteServers: [String]
    public private(set) var anisetteServerLists: [String: [String]]?
    public var remoteConsentAccepted: Bool {
        didSet { remoteConsentRevision = 2 }
    }
    private var remoteConsentRevision: Int
    public var dynamicUpload: Bool
    public var uploadChunkMb: Int
    public var refreshWindowHours: Int
    public var refreshIntervalMinutes: Int?
    public var autoRefreshEnabled: Bool
    public var privacyMode: Bool
    public var ignorePreflightErrors: Bool
    public var notificationsEnabled = false
    public var showMenuBarIcon: Bool

    public init(
        anisetteMode: String = "auto",
        remoteServers: [String] = [],
        remoteConsentAccepted: Bool = true,
        dynamicUpload: Bool = true,
        uploadChunkMb: Int = 1,
        refreshWindowHours: Int = 120,
        refreshIntervalMinutes: Int? = nil,
        autoRefreshEnabled: Bool = true,
        privacyMode: Bool = false,
        ignorePreflightErrors: Bool = false,
        showMenuBarIcon: Bool = true
    ) {
        self.anisetteMode = anisetteMode
        self.remoteServers = remoteServers
        self.remoteConsentAccepted = remoteConsentAccepted
        self.remoteConsentRevision = 2
        self.dynamicUpload = dynamicUpload
        self.uploadChunkMb = uploadChunkMb
        self.refreshWindowHours = refreshWindowHours
        self.refreshIntervalMinutes = refreshIntervalMinutes
        self.autoRefreshEnabled = autoRefreshEnabled
        self.privacyMode = privacyMode
        self.ignorePreflightErrors = ignorePreflightErrors
        self.showMenuBarIcon = showMenuBarIcon
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.anisetteMode = try c.decodeIfPresent(String.self, forKey: .anisetteMode) ?? "auto"
        self.remoteServers = try c.decodeIfPresent([String].self, forKey: .remoteServers) ?? []
        self.anisetteServerLists = try c.decodeIfPresent([String: [String]].self, forKey: .anisetteServerLists)
        let revision = try c.decodeIfPresent(Int.self, forKey: .remoteConsentRevision) ?? 0
        let accepted = try c.decodeIfPresent(Bool.self, forKey: .remoteConsentAccepted) ?? false
        self.remoteConsentAccepted = revision == 2 && accepted
        self.remoteConsentRevision = 2
        self.dynamicUpload = try c.decodeIfPresent(Bool.self, forKey: .dynamicUpload) ?? true
        self.uploadChunkMb = try c.decodeIfPresent(Int.self, forKey: .uploadChunkMb) ?? 1
        self.refreshWindowHours = try c.decodeIfPresent(Int.self, forKey: .refreshWindowHours) ?? 120
        self.refreshIntervalMinutes = try c.decodeIfPresent(Int.self, forKey: .refreshIntervalMinutes)
        self.autoRefreshEnabled = try c.decodeIfPresent(Bool.self, forKey: .autoRefreshEnabled) ?? true
        self.privacyMode = try c.decodeIfPresent(Bool.self, forKey: .privacyMode) ?? false
        self.ignorePreflightErrors = try c.decodeIfPresent(Bool.self, forKey: .ignorePreflightErrors) ?? false
        self.notificationsEnabled = try c.decodeIfPresent(Bool.self, forKey: .notificationsEnabled) ?? false
        self.showMenuBarIcon = try c.decodeIfPresent(Bool.self, forKey: .showMenuBarIcon) ?? true
    }

    enum CodingKeys: String, CodingKey {
        case anisetteMode = "anisette_mode"
        case remoteServers = "remote_servers"
        case anisetteServerLists = "anisette_server_lists"
        case remoteConsentAccepted = "remote_consent_accepted"
        case remoteConsentRevision = "remote_consent_revision"
        case dynamicUpload = "dynamic_upload"
        case uploadChunkMb = "upload_chunk_mb"
        case refreshWindowHours = "refresh_window_hours"
        case refreshIntervalMinutes = "refresh_interval_minutes"
        case autoRefreshEnabled = "auto_refresh_enabled"
        case privacyMode = "privacy_mode"
        case ignorePreflightErrors = "ignore_preflight_errors"
        case notificationsEnabled = "notifications_enabled"
        case showMenuBarIcon = "show_menu_bar_icon"
    }
}

private struct AnisetteCheckResponse: Decodable {
    struct Result: Decodable { let url: String }
    let result: Result
}

public struct ProfileStatusDTO: Sendable, Decodable, Equatable {
    public let schemaVersion: Int
    public let profileVersion: Int
    public let publishedAt: String
    public let plistContentType: String

    enum CodingKeys: String, CodingKey {
        case schemaVersion = "schema_version"
        case profileVersion = "profile_version"
        case publishedAt = "published_at"
        case plistContentType = "plist_content_type"
    }
}

public struct DeviceDiscoveryDTO: Sendable, Decodable {
    public let devices: [DeviceSummaryDTO]
    public let deviceError: IPCFailureDetails?

    enum CodingKeys: String, CodingKey {
        case devices
        case deviceError = "device_error"
    }
}
private struct DevicesListResponse: Decodable { let result: DeviceDiscoveryDTO }
private struct PreflightResponse: Decodable { let result: PreflightReportDTO }
private struct SettingsResponse: Decodable { let result: AppSettingsDTO }
private struct AccountsListResult: Decodable { let accounts: [AccountRecordDTO] }
private struct AccountsListResponse: Decodable { let result: AccountsListResult }
private struct TeamsListResponse: Decodable {
    struct Result: Decodable { let teams: [DeveloperTeamDTO] }
    let result: Result
}
private struct JobStatusResponse: Decodable { let result: JobProgressNotification }
public struct InstallationDTO: Decodable, Sendable {
    public let deviceUdid: String
    public let originalBundleId: String
    public let signedBundleId: String
    public let teamId: String?
    public let extensions: [String: String]
    public let version: String
    public let pending: Bool
    enum CodingKeys: String, CodingKey {
        case deviceUdid = "device_udid"
        case originalBundleId = "original_bundle_id"
        case signedBundleId = "signed_bundle_id"
        case teamId = "team_id"
        case extensions, version, pending
    }
}
public struct InstallHistoryDTO: Decodable, Identifiable, Sendable {
    public let id: Int
    public let ts: String
    public let outcome: String
    public let message: String
}
public struct AppsListResult: Decodable, Sendable {
    public let apps: [ManagedAppDTO]
    public let installations: [InstallationDTO]?
    public let history: [InstallHistoryDTO]?
}
private struct AppsListResponse: Decodable { let result: AppsListResult }
private struct ProfileStatusResponse: Decodable { let result: ProfileStatusDTO }
public struct RefreshNowResultDTO: Sendable, Decodable, Equatable {
    public let waitingForDevice: Bool?
    public let dueCount: Int
    public let started: Bool?
    public let jobId: String?

    enum CodingKeys: String, CodingKey {
        case started
        case waitingForDevice = "waiting_for_device"
        case dueCount = "due_count"
        case jobId = "job_id"
    }
}
private struct RefreshNowResponse: Decodable { let result: RefreshNowResultDTO }
private struct StartJobResult: Decodable { let jobId: String; enum CodingKeys: String, CodingKey { case jobId = "job_id" } }
private struct StartJobResponse: Decodable { let result: StartJobResult }

extension IPCClient {
    public func listDevices() async throws -> [DeviceSummaryDTO] {
        let discovery = try await discoverDevices()
        if let details = discovery.deviceError {
            throw IPCClientError.remoteFailure(code: -32010, details: details)
        }
        return discovery.devices
    }

    public func discoverDevices() async throws -> DeviceDiscoveryDTO {
        let raw = try await sendRawRequest(method: "devices.list", params: [:])
        return try JSONDecoder().decode(DevicesListResponse.self, from: raw).result
    }

    public func inspectIPA(path: String, ignorePreflight: Bool = false) async throws -> PreflightReportDTO {
        let raw = try await sendRawRequest(
            method: "ipa.inspect",
            params: ["path": path, "ignore_preflight_errors": ignorePreflight]
        )
        return try JSONDecoder().decode(PreflightResponse.self, from: raw).result
    }

    public func getSettings() async throws -> AppSettingsDTO {
        let raw = try await sendRawRequest(method: "settings.get", params: [:])
        return try JSONDecoder().decode(SettingsResponse.self, from: raw).result
    }

    public func setSettings(_ settings: AppSettingsDTO) async throws {
        let data = try JSONEncoder().encode(settings)
        guard let dict = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw IPCClientError.invalidResponse
        }
        _ = try await sendRawRequest(method: "settings.set", params: dict)
    }

    public func listAccounts() async throws -> [AccountRecordDTO] {
        let raw = try await sendRawRequest(method: "accounts.list", params: [:])
        return try JSONDecoder().decode(AccountsListResponse.self, from: raw).result.accounts
    }

    public func addAccount(_ account: AccountRecordDTO) async throws {
        let data = try JSONEncoder().encode(account)
        guard let dict = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw IPCClientError.invalidResponse
        }
        _ = try await sendRawRequest(method: "accounts.add", params: dict)
    }

    public func listDeveloperTeams(appleId: String) async throws -> [DeveloperTeamDTO] {
        let raw = try await sendRawRequest(method: "accounts.teams", params: ["apple_id": appleId])
        return try JSONDecoder().decode(TeamsListResponse.self, from: raw).result.teams
    }

    public func getJobStatus(id: String) async throws -> JobProgressNotification {
        let raw = try await sendRawRequest(method: "job.status", params: ["job_id": id])
        return try JSONDecoder().decode(JobStatusResponse.self, from: raw).result
    }

    public func listManagedApps() async throws -> [ManagedAppDTO] {
        try await inventory().apps
    }

    public func inventory() async throws -> AppsListResult {
        let raw = try await sendRawRequest(method: "apps.list", params: [:])
        return try JSONDecoder().decode(AppsListResponse.self, from: raw).result
    }

    public func getProfileStatus() async throws -> ProfileStatusDTO {
        let raw = try await sendRawRequest(method: "profile.status", params: [:])
        return try JSONDecoder().decode(ProfileStatusResponse.self, from: raw).result
    }

    public func triggerRefreshNow(force: Bool = false, jobId: String? = nil, appId: String? = nil) async throws -> RefreshNowResultDTO {
        var params: [String: Any] = ["force": force]
        params["app_id"] = appId
        params["client_job_id"] = jobId
        let raw = try await sendRawRequest(method: "refresh.now", params: params)
        return try JSONDecoder().decode(RefreshNowResponse.self, from: raw).result
    }

    /// Sends pre-encoded job parameters; `Data` keeps the call Sendable under
    /// strict concurrency on every supported Xcode version.
    public func startJob(paramsJSON: Data) async throws -> String {
        let raw = try await sendRawRequest(method: "job.start", paramsJSON: paramsJSON)
        return try JSONDecoder().decode(StartJobResponse.self, from: raw).result.jobId
    }

    public func removeAccount(appleId: String, keepSigningKeys: Bool = false) async throws {
        let method = keepSigningKeys ? "accounts.signOut" : "accounts.remove"
        _ = try await sendRawRequest(method: method, params: ["apple_id": appleId])
    }

    public func setAppAutoRefresh(id: String, enabled: Bool) async throws {
        _ = try await sendRawRequest(method: "apps.setAutoRefresh", params: ["id": id, "enabled": enabled])
    }

    public func removeManagedApp(id: String) async throws {
        _ = try await sendRawRequest(method: "apps.remove", params: ["id": id])
    }

    public func checkAnisetteServer() async throws -> String {
        let raw = try await sendRawRequest(method: "anisette.checkServer", params: [:])
        return try JSONDecoder().decode(AnisetteCheckResponse.self, from: raw).result.url
    }

    public func resetAnisette() async throws {
        _ = try await sendRawRequest(method: "anisette.reset", params: [:])
    }

    public func exportPairingFile(udid: String, confirmed: Bool) async throws -> Data {
        let raw = try await sendRawRequest(
            method: "devices.pairing.export",
            params: ["udid": udid, "confirmed": confirmed]
        )
        let resp = try JSONDecoder().decode(PairingExportResponse.self, from: raw)
        guard let data = Data(base64Encoded: resp.result.pairingBase64) else {
            throw IPCClientError.invalidResponse
        }
        return data
    }

    public func listInstalledDeviceApps(udid: String) async throws -> [InstalledAppDTO] {
        let raw = try await sendRawRequest(method: "devices.apps.list", params: ["udid": udid])
        return try JSONDecoder().decode(InstalledAppsResponse.self, from: raw).result.apps
    }

    public func loginAppleID(
        appleId: String,
        password: String,
        preferSms: Bool = false
    ) async throws -> AppleLoginResultDTO {
        updateAppleChallenge(isPending: false)
        let raw = try await sendRawRequest(
            method: "accounts.login",
            params: [
                "apple_id": appleId,
                "password": password,
                "prefer_sms": preferSms
            ],
            // GrandSlam SRP + Anisette provisioning + optional SMS delivery can
            // legitimately exceed the generic 45 s deadline on slow networks;
            // killing the request also kills the stdio daemon and the pending
            // 2FA session with it.
            timeout: .seconds(180)
        )
        let result = try JSONDecoder().decode(AppleLoginResponse.self, from: raw).result
        updateAppleChallenge(isPending: result.status == "needs_2fa" && result.sessionId != nil)
        return result
    }

    public func requestAppleSMS2FA(
        sessionId: String,
        phoneId: Int? = nil
    ) async throws -> AppleLoginResultDTO {
        var params: [String: Any] = ["session_id": sessionId]
        if let phoneId {
            params["phone_id"] = phoneId
        }
        let raw = try await sendRawRequest(
            method: "accounts.requestSms2fa",
            params: params,
            timeout: .seconds(180)
        )
        return try JSONDecoder().decode(AppleLoginResponse.self, from: raw).result
    }

    public func cancelApple2FA(sessionId: String) async throws {
        _ = try await sendRawRequest(method: "accounts.cancel2fa", params: ["session_id": sessionId])
        updateAppleChallenge(isPending: false)
    }

    public func submitApple2FA(sessionId: String, code: String) async throws -> AppleLoginResultDTO {
        let raw = try await sendRawRequest(
            method: "accounts.submit2fa",
            params: ["session_id": sessionId, "code": code],
            timeout: .seconds(180)
        )
        let result = try JSONDecoder().decode(AppleLoginResponse.self, from: raw).result
        updateAppleChallenge(isPending: false)
        return result
    }
}

public struct InstalledAppDTO: Sendable, Decodable, Identifiable, Equatable {
    public var id: String { bundleId }
    public let bundleId: String
    public let name: String
    public let version: String?

    enum CodingKeys: String, CodingKey {
        case name, version
        case bundleId = "bundle_id"
    }
}

public struct TrustedPhoneDTO: Sendable, Decodable, Identifiable, Equatable, Hashable {
    public let id: Int
    public let display: String
    public let pushMode: String

    enum CodingKeys: String, CodingKey {
        case id, display
        case pushMode = "push_mode"
    }
}

public struct AppleLoginResultDTO: Sendable, Decodable, Equatable {
    public let status: String
    public let sessionId: String?
    public let method: String?
    public let account: AccountRecordDTO?
    public let trustedPhones: [TrustedPhoneDTO]?
    public let selectedPhoneId: Int?
    public let selectedPhoneMode: String?

    enum CodingKeys: String, CodingKey {
        case status, method, account
        case sessionId = "session_id"
        case trustedPhones = "trusted_phones"
        case selectedPhoneId = "selected_phone_id"
        case selectedPhoneMode = "selected_phone_mode"
    }
}

private struct InstalledAppsResult: Decodable { let apps: [InstalledAppDTO] }
private struct InstalledAppsResponse: Decodable { let result: InstalledAppsResult }
private struct AppleLoginResponse: Decodable { let result: AppleLoginResultDTO }

private struct PairingExportResult: Decodable {
    let pairingBase64: String
    enum CodingKeys: String, CodingKey { case pairingBase64 = "pairing_base64" }
}

private struct PairingExportResponse: Decodable {
    let result: PairingExportResult
}
