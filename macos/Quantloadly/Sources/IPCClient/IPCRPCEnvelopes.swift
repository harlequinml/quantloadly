import Foundation

public struct DaemonHello: Sendable, Decodable, Equatable {
    public let protocolVersion: Int
    public let version: String
    public let pid: Int
    public let transport: String
    public let supportsInstallIdentity: Bool?
    public let supportsJobStatus: Bool?
    public let supportsAnisetteServerLists: Bool?
    public let supportsSignInLimits: Bool?

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol"
        case version
        case pid
        case transport
        case supportsInstallIdentity = "supports_install_identity"
        case supportsJobStatus = "supports_job_status"
        case supportsAnisetteServerLists = "supports_anisette_server_lists"
        case supportsSignInLimits = "supports_sign_in_limits"
    }
}

public struct JobProgressNotification: Sendable, Decodable, Equatable {
    public let jobId: String
    public let stage: String
    public let percent: Int
    public let message: String
    public let terminal: Bool
    public let installationStarted: Bool?
    public let errorCode: String?

    enum CodingKeys: String, CodingKey {
        case jobId = "job_id"
        case stage
        case percent
        case message
        case terminal
        case installationStarted = "installation_started"
        case errorCode = "error_code"
    }
}

public enum IPCTransportMode: Sendable {
    case unixSocket(path: String)
    case stdio(executablePath: String)
}

public struct IPCFailureDetails: Decodable, Sendable {
    public let code: String
    public let rawCode: String?
    public let message: String
    public let retryable: Bool

    enum CodingKeys: String, CodingKey {
        case code, message, retryable
        case rawCode = "raw_code"
    }
}

public enum IPCClientError: LocalizedError, Sendable {
    case notConnected
    case socketPathTooLong
    case connectFailed(Int32)
    case writeFailed
    case requestTimedOut
    case frameTooLarge
    case tooManyRequests
    case invalidResponse
    case protocolVersionMismatch(Int)
    case remoteError(code: Int, message: String)
    case remoteFailure(code: Int, details: IPCFailureDetails)
    case disconnected

    public var errorDescription: String? {
        switch self {
        case .notConnected:
            return String(localized: "Not connected to Quantloadly daemon.")
        case .socketPathTooLong:
            return String(localized: "The IPC socket path must fit in 103 bytes on macOS.")
        case .connectFailed(let code):
            return String(localized: "Failed connecting to Quantloadly daemon (errno \(code)).")
        case .writeFailed:
            return String(localized: "Failed sending request to Quantloadly daemon.")
        case .requestTimedOut:
            return String(localized: "The Quantloadly daemon did not respond in time.")
        case .frameTooLarge:
            return String(localized: "The IPC request exceeds the supported size.")
        case .tooManyRequests:
            return String(localized: "The Quantloadly daemon already has too many pending requests.")
        case .invalidResponse:
            return String(localized: "Received an invalid response from Quantloadly daemon.")
        case .protocolVersionMismatch(let version):
            return String(localized: "The Quantloadly daemon uses unsupported IPC protocol \(version).")
        case .remoteError(_, let message):
            return message
        case .remoteFailure(_, let details):
            return QLErrorText.describe(code: details.code, detail: details.message, rawCode: details.rawCode)
        case .disconnected:
            return String(localized: "Disconnected from Quantloadly daemon.")
        }
    }
}

struct RPCErrorEnvelope: Decodable {
    let code: Int
    let message: String
    let data: IPCFailureDetails?

    enum CodingKeys: String, CodingKey { case code, message, data }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        code = try fields.decode(Int.self, forKey: .code)
        message = try fields.decode(String.self, forKey: .message)
        data = try? fields.decode(IPCFailureDetails.self, forKey: .data)
    }
}

struct RPCGenericEnvelope: Decodable {
    let id: Int?
    let method: String?
    let error: RPCErrorEnvelope?
}

struct JobProgressEnvelope: Decodable {
    let params: JobProgressNotification
}

struct CancelJobResult: Decodable {
    let cancelled: Bool
}

struct CancelJobResponse: Decodable {
    let result: CancelJobResult
}

struct DaemonHelloResponse: Decodable {
    let result: DaemonHello
}
