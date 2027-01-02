import Foundation

extension IPCClient {
    /// Apple's services and the Anisette servers in front of them can take longer than the
    /// usual limit. A request that times out can also stop the stdio daemon with its 2FA session.
    private static let appleTimeout = Duration.seconds(180)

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

    public func cancelJob(id jobId: String) async throws -> Bool {
        let raw = try await sendRawRequest(method: "job.cancel", params: ["job_id": jobId])
        return try JSONDecoder().decode(CancelJobResponse.self, from: raw).result.cancelled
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
        let raw = try await sendRawRequest(
            method: "accounts.teams", params: ["apple_id": appleId], timeout: Self.appleTimeout
        )
        return try JSONDecoder().decode(TeamsListResponse.self, from: raw).result.teams
    }

    public func listCertificates(appleId: String, teamId: String? = nil) async throws -> [DevelopmentCertificateDTO] {
        var params: [String: Any] = ["apple_id": appleId]
        if let teamId, !teamId.isEmpty {
            params["team_id"] = teamId
        }
        let raw = try await sendRawRequest(method: "accounts.listCertificates", params: params, timeout: Self.appleTimeout)
        return try JSONDecoder().decode(CertificatesListResponse.self, from: raw).result.certificates
    }

    public func revokeCertificate(
        appleId: String,
        teamId: String? = nil,
        serialNumber: String,
        confirmed: Bool
    ) async throws {
        var params: [String: Any] = [
            "apple_id": appleId,
            "serial_number": serialNumber,
            "confirmed": confirmed
        ]
        if let teamId, !teamId.isEmpty {
            params["team_id"] = teamId
        }
        _ = try await sendRawRequest(method: "accounts.revokeCertificate", params: params, timeout: Self.appleTimeout)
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
            timeout: Self.appleTimeout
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
            timeout: Self.appleTimeout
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
            timeout: Self.appleTimeout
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
    /// Why Apple did not send the first SMS. The sign-in then waits for another way to confirm.
    public let smsError: SMSErrorDTO?

    enum CodingKeys: String, CodingKey {
        case status, method, account
        case sessionId = "session_id"
        case trustedPhones = "trusted_phones"
        case selectedPhoneId = "selected_phone_id"
        case selectedPhoneMode = "selected_phone_mode"
        case smsError = "sms_error"
    }
}

public struct SMSErrorDTO: Sendable, Decodable, Equatable {
    public let code: String
    public let message: String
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
