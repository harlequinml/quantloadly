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
    /// App Groups in the extension's original signature, for information only.
    public let appGroups: [String]?

    enum CodingKeys: String, CodingKey {
        case name
        case bundleId = "bundle_id"
        case relativePath = "relative_path"
        case hasEmbeddedProfile = "has_embedded_profile"
        case appGroups = "app_groups"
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
    public private(set) var iconBase64: String?

    public mutating func takeIcon() -> String? {
        defer { iconBase64 = nil }
        return iconBase64
    }
    /// App Groups in the main executable's original signature.
    public let appGroups: [String]?

    /// Every group the original app and its extensions were signed with.
    public var declaredAppGroups: [String] {
        var seen = Set<String>()
        return ((appGroups ?? []) + plugins.flatMap { $0.appGroups ?? [] })
            .filter { seen.insert($0).inserted }
    }

    enum CodingKeys: String, CodingKey {
        case version, architectures, plugins, warnings, errors
        case appGroups = "app_groups"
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

    public init(
        appleId: String, teamId: String?, teamName: String?, isPaid: Bool,
        anisetteOrigin: String, cachedAppIdsRemaining: Int?
    ) {
        self.appleId = appleId
        self.teamId = teamId
        self.teamName = teamName
        self.isPaid = isPaid
        self.anisetteOrigin = anisetteOrigin
        self.cachedAppIdsRemaining = cachedAppIdsRemaining
    }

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

public struct DevelopmentCertificateDTO: Sendable, Decodable, Identifiable, Equatable {
    public var id: String { serialNumber }
    public let serialNumber: String
    public let name: String
    public let machineName: String?
    public let expirationDate: String?
    public let status: String?
    public let certificateId: String?

    enum CodingKeys: String, CodingKey {
        case name, status
        case serialNumber = "serial_number"
        case machineName = "machine_name"
        case expirationDate = "expiration_date"
        case certificateId = "certificate_id"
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

    public var refreshThresholdOptions: [Int] {
        var options = Array(stride(from: 120, through: 6, by: -6))
        // Keep a custom threshold from an older client selectable until the user changes it.
        if !options.contains(refreshWindowHours) {
            options.append(refreshWindowHours)
            options.sort(by: >)
        }
        return options
    }
    public var autoRefreshEnabled: Bool
    public var privacyMode: Bool
    public var ignorePreflightErrors: Bool
    public var notificationsEnabled = false
    public var refreshResultsEnabled = true
    public var showMenuBarIcon: Bool
    public var allowCustomLocalAnisette: Bool
    public var customAnisetteUrl: String?

    public init(
        anisetteMode: String = "auto",
        remoteServers: [String] = [],
        remoteConsentAccepted: Bool = true,
        dynamicUpload: Bool = true,
        uploadChunkMb: Int = 1,
        refreshWindowHours: Int = 120,
        autoRefreshEnabled: Bool = true,
        privacyMode: Bool = false,
        ignorePreflightErrors: Bool = false,
        showMenuBarIcon: Bool = true,
        allowCustomLocalAnisette: Bool = false,
        customAnisetteUrl: String? = nil
    ) {
        self.anisetteMode = anisetteMode
        self.remoteServers = remoteServers
        self.remoteConsentAccepted = remoteConsentAccepted
        self.remoteConsentRevision = 2
        self.dynamicUpload = dynamicUpload
        self.uploadChunkMb = uploadChunkMb
        self.refreshWindowHours = refreshWindowHours
        self.autoRefreshEnabled = autoRefreshEnabled
        self.privacyMode = privacyMode
        self.ignorePreflightErrors = ignorePreflightErrors
        self.showMenuBarIcon = showMenuBarIcon
        self.allowCustomLocalAnisette = allowCustomLocalAnisette
        self.customAnisetteUrl = customAnisetteUrl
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
        self.autoRefreshEnabled = try c.decodeIfPresent(Bool.self, forKey: .autoRefreshEnabled) ?? true
        self.privacyMode = try c.decodeIfPresent(Bool.self, forKey: .privacyMode) ?? false
        self.ignorePreflightErrors = try c.decodeIfPresent(Bool.self, forKey: .ignorePreflightErrors) ?? false
        self.notificationsEnabled = try c.decodeIfPresent(Bool.self, forKey: .notificationsEnabled) ?? false
        self.refreshResultsEnabled = try c.decodeIfPresent(Bool.self, forKey: .refreshResultsEnabled) ?? true
        self.showMenuBarIcon = try c.decodeIfPresent(Bool.self, forKey: .showMenuBarIcon) ?? true
        self.allowCustomLocalAnisette = try c.decodeIfPresent(Bool.self, forKey: .allowCustomLocalAnisette) ?? false
        self.customAnisetteUrl = try c.decodeIfPresent(String.self, forKey: .customAnisetteUrl)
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
        case autoRefreshEnabled = "auto_refresh_enabled"
        case privacyMode = "privacy_mode"
        case ignorePreflightErrors = "ignore_preflight_errors"
        case notificationsEnabled = "notifications_enabled"
        case refreshResultsEnabled = "refresh_results_enabled"
        case showMenuBarIcon = "show_menu_bar_icon"
        case allowCustomLocalAnisette = "allow_custom_local_anisette"
        case customAnisetteUrl = "custom_anisette_url"
    }
}

struct AnisetteCheckResponse: Decodable {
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
struct DevicesListResponse: Decodable { let result: DeviceDiscoveryDTO }
struct PreflightResponse: Decodable { let result: PreflightReportDTO }
struct SettingsResponse: Decodable { let result: AppSettingsDTO }
struct AccountsListResult: Decodable { let accounts: [AccountRecordDTO] }
struct AccountsListResponse: Decodable { let result: AccountsListResult }
struct TeamsListResponse: Decodable {
    struct Result: Decodable { let teams: [DeveloperTeamDTO] }
    let result: Result
}
struct CertificatesListResponse: Decodable {
    struct Result: Decodable { let certificates: [DevelopmentCertificateDTO] }
    let result: Result
}
struct JobStatusResponse: Decodable { let result: JobProgressNotification }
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
struct AppsListResponse: Decodable { let result: AppsListResult }
struct ProfileStatusResponse: Decodable { let result: ProfileStatusDTO }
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
struct RefreshNowResponse: Decodable { let result: RefreshNowResultDTO }
struct StartJobResult: Decodable { let jobId: String; enum CodingKeys: String, CodingKey { case jobId = "job_id" } }
struct StartJobResponse: Decodable { let result: StartJobResult }
