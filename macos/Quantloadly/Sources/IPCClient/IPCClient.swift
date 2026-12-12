import Darwin
import Foundation
import os

public struct DaemonHello: Sendable, Decodable, Equatable {
    public let protocolVersion: Int
    public let version: String
    public let pid: Int
    public let transport: String
    public let supportsInstallIdentity: Bool?
    public let supportsJobStatus: Bool?
    public let supportsAnisetteServerLists: Bool?

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol"
        case version
        case pid
        case transport
        case supportsInstallIdentity = "supports_install_identity"
        case supportsJobStatus = "supports_job_status"
        case supportsAnisetteServerLists = "supports_anisette_server_lists"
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
            return "Not connected to Quantloadly daemon."
        case .socketPathTooLong:
            return "IPC socket path exceeds macOS 104-byte limit."
        case .connectFailed(let code):
            return "Failed connecting to Quantloadly daemon (errno \(code))."
        case .writeFailed:
            return "Failed sending request to Quantloadly daemon."
        case .requestTimedOut:
            return "The Quantloadly daemon did not respond in time."
        case .frameTooLarge:
            return "The IPC request exceeds the supported size."
        case .tooManyRequests:
            return "The Quantloadly daemon already has too many pending requests."
        case .invalidResponse:
            return "Received an invalid response from Quantloadly daemon."
        case .protocolVersionMismatch(let version):
            return "The Quantloadly daemon uses unsupported IPC protocol \(version)."
        case .remoteError(_, let message):
            return message
        case .remoteFailure(_, let details):
            return details.message
        case .disconnected:
            return "Disconnected from Quantloadly daemon."
        }
    }
}

private struct RPCErrorEnvelope: Decodable {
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

private struct RPCGenericEnvelope: Decodable {
    let id: Int?
    let method: String?
    let error: RPCErrorEnvelope?
}

private struct JobProgressEnvelope: Decodable {
    let params: JobProgressNotification
}

private struct CancelJobResult: Decodable {
    let cancelled: Bool
}

private struct CancelJobResponse: Decodable {
    let result: CancelJobResult
}

private struct DaemonHelloResponse: Decodable {
    let result: DaemonHello
}

/// Swift 6 strict-concurrency JSON-RPC 2.0 client over Unix Domain Socket or `--stdio`.
public actor IPCClient {
    private struct PendingRequest {
        let continuation: CheckedContinuation<Data, Error>
        let timeout: Task<Void, Never>
        let method: String

        var isAppleAuth: Bool {
            method == "accounts.login" || method == "accounts.requestSms2fa" || method == "accounts.submit2fa"
        }
    }

    private static let maximumRequestBytes = 1024 * 1024
    private static let maximumResponseBytes = 8 * 1024 * 1024

    private let mode: IPCTransportMode
    private let requestTimeout: Duration
    private let daemonEnvironment: [String: String]?
    private var nextId: Int = 1
    private var connectionID: UInt64 = 0
    private var writeHandle: FileHandle?
    private var writerQueue: DispatchQueue?
    private let childProcess = OSAllocatedUnfairLock<Process?>(initialState: nil)
    private var pending: [Int: PendingRequest] = [:]
    private var appleChallengeDeadline: ContinuousClock.Instant?
    private var deviceContinuation: AsyncStream<Void>.Continuation?
    private var notificationContinuations: [UUID: AsyncStream<JobProgressNotification>.Continuation] = [:]

    public init(
        mode: IPCTransportMode,
        requestTimeout: Duration = .seconds(45),
        daemonEnvironment: [String: String]? = nil
    ) {
        self.mode = mode
        self.requestTimeout = requestTimeout
        self.daemonEnvironment = daemonEnvironment
    }

    deinit {
        if let writer = writeHandle, case .unixSocket = mode {
            _ = Darwin.shutdown(writer.fileDescriptor, SHUT_RDWR)
        }
        for subscriber in notificationContinuations.values {
            subscriber.finish()
        }
        terminateChildSynchronously()
    }

    public func connect() throws {
        if writeHandle != nil {
            disconnect()
        }
        let reader: FileHandle
        switch mode {
        case .unixSocket(let path):
            let fd = try Self.openUnixSocket(path: path)
            let writer = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
            let readFD = Darwin.dup(fd)
            guard readFD >= 0 else {
                throw IPCClientError.connectFailed(errno)
            }
            reader = FileHandle(fileDescriptor: readFD, closeOnDealloc: true)
            writeHandle = writer
        case .stdio(let executablePath):
            let process = Process()
            process.executableURL = URL(fileURLWithPath: executablePath)
            process.arguments = ["serve", "--stdio"]
            // Leaving the property unset inherits HOME. Assigning nil can clear the environment.
            if let daemonEnvironment {
                process.environment = daemonEnvironment
            }
            let inPipe = Pipe()
            let outPipe = Pipe()
            let errPipe = Pipe()
            let writer = inPipe.fileHandleForWriting
            guard Darwin.fcntl(writer.fileDescriptor, F_SETNOSIGPIPE, 1) != -1 else {
                throw IPCClientError.connectFailed(errno)
            }
            process.standardInput = inPipe
            process.standardOutput = outPipe
            process.standardError = errPipe
            try process.run()
            childProcess.withLock { $0 = process }
            writeHandle = writer
            reader = outPipe.fileHandleForReading
            Self.drainStderr(errPipe.fileHandleForReading)
        }
        connectionID &+= 1
        writerQueue = DispatchQueue(label: "com.quantloadly.ipc.writer")
        startReader(reader, generation: connectionID)
    }

    public func disconnect() {
        connectionID &+= 1
        appleChallengeDeadline = nil
        if let writer = writeHandle, case .unixSocket = mode {
            _ = Darwin.shutdown(writer.fileDescriptor, SHUT_RDWR)
        }
        writeHandle = nil
        writerQueue = nil
        terminateChildSynchronously()

        deviceContinuation?.finish()
        deviceContinuation = nil
        let subscribers = notificationContinuations
        notificationContinuations.removeAll()
        for subscriber in subscribers.values {
            subscriber.finish()
        }
        let requests = pending
        pending.removeAll()
        for request in requests.values {
            request.timeout.cancel()
            request.continuation.resume(throwing: IPCClientError.disconnected)
        }
    }

    public func deviceChanges() async throws -> AsyncStream<Void> {
        deviceContinuation?.finish()
        let stream = AsyncStream<Void>(bufferingPolicy: .bufferingNewest(1)) { deviceContinuation = $0 }
        _ = try await sendRawRequest(method: "devices.watch", params: ["enabled": true])
        return stream
    }

    public func stopWatchingDevices() async {
        guard deviceContinuation != nil else { return }
        deviceContinuation?.finish()
        deviceContinuation = nil
        _ = try? await sendRawRequest(method: "devices.watch", params: ["enabled": false])
    }

    public func notifications() -> AsyncStream<JobProgressNotification> {
        let id = UUID()
        return AsyncStream(bufferingPolicy: .bufferingNewest(256)) { continuation in
            notificationContinuations[id] = continuation
            continuation.onTermination = { [weak self] _ in
                Task { await self?.removeNotificationSubscriber(id: id) }
            }
        }
    }

    private func removeNotificationSubscriber(id: UUID) {
        notificationContinuations.removeValue(forKey: id)
    }

    public func hello() async throws -> DaemonHello {
        let raw = try await sendRequest(method: "daemon.hello", params: [:])
        let hello = try JSONDecoder().decode(DaemonHelloResponse.self, from: raw).result
        guard hello.protocolVersion == 1 else {
            disconnect()
            throw IPCClientError.protocolVersionMismatch(hello.protocolVersion)
        }
        return hello
    }

    public func cancelJob(id jobId: String) async throws -> Bool {
        let raw = try await sendRequest(method: "job.cancel", params: ["job_id": jobId])
        return try JSONDecoder().decode(CancelJobResponse.self, from: raw).result.cancelled
    }

    internal func sendRawRequest(
        method: String,
        params: [String: Any],
        timeout: Duration? = nil
    ) async throws -> Data {
        try await sendRequest(method: method, params: params, timeout: timeout)
    }

    internal func sendRawRequest(method: String, paramsJSON: Data) async throws -> Data {
        guard let params = try JSONSerialization.jsonObject(with: paramsJSON) as? [String: Any] else {
            throw IPCClientError.invalidResponse
        }
        return try await sendRequest(method: method, params: params)
    }

    private func sendRequest(
        method: String,
        params: [String: Any],
        timeout: Duration? = nil
    ) async throws -> Data {
        try Task.checkCancellation()
        if writeHandle == nil {
            try connect()
        }
        guard let writer = writeHandle, let queue = writerQueue else {
            throw IPCClientError.notConnected
        }

        guard pending.count < 64 else { throw IPCClientError.tooManyRequests }
        let reqId = nextId
        nextId += 1
        let payload: [String: Any] = [
            "jsonrpc": "2.0",
            "id": reqId,
            "method": method,
            "params": params
        ]
        var encoded = try JSONSerialization.data(withJSONObject: payload, options: [])
        guard encoded.count <= Self.maximumRequestBytes else {
            throw IPCClientError.frameTooLarge
        }
        encoded.append(0x0A)
        let data = encoded
        let generation = connectionID
        let deadline = timeout ?? requestTimeout
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let timeout = Task { [weak self] in
                    do {
                        try await Task.sleep(for: deadline)
                    } catch {
                        return
                    }
                    await self?.handleRequestTimeout(reqId)
                }
                pending[reqId] = PendingRequest(continuation: continuation, timeout: timeout, method: method)
                queue.async { [weak self] in
                    do {
                        try writer.write(contentsOf: data)
                    } catch {
                        Task { await self?.handleWriteFailure(generation: generation, requestID: reqId) }
                    }
                }
            }
        } onCancel: {
            Task { await self.failRequest(reqId, error: CancellationError()) }
        }
    }

    private func startReader(_ reader: FileHandle, generation: UInt64) {
        DispatchQueue(label: "com.quantloadly.ipc.reader").async { [weak self] in
            var buffer = Data()
            var raw = [UInt8](repeating: 0, count: 4096)
            while self != nil {
                let count = Darwin.read(reader.fileDescriptor, &raw, raw.count)
                if count < 0 && errno == EINTR { continue }
                if count <= 0 { break }

                var unread = raw[..<count]
                var batch: [Data] = []
                var oversized = false
                // The buffered prefix contains no newline. Scan each new byte once.
                while let newline = unread.firstIndex(of: 0x0A) {
                    buffer.append(contentsOf: unread[..<newline])
                    if buffer.count > Self.maximumResponseBytes {
                        oversized = true
                        break
                    }
                    if !buffer.isEmpty {
                        batch.append(buffer)
                        buffer = Data()
                    }
                    unread = unread[(newline + 1)...]
                }
                if !oversized { buffer.append(contentsOf: unread) }
                if !batch.isEmpty {
                    // Hand off one batch at a time to preserve wire order and bound queued data.
                    let acknowledged = DispatchSemaphore(value: 0)
                    let frames = batch
                    Task { [weak self] in
                        await self?.handleFrames(frames, generation: generation)
                        acknowledged.signal()
                    }
                    acknowledged.wait()
                }
                if oversized || buffer.count > Self.maximumResponseBytes { break }
            }
            Task { [weak self] in await self?.handleEOF(generation: generation) }
        }
    }

    private func handleFrames(_ frames: [Data], generation: UInt64) {
        guard generation == connectionID, writeHandle != nil else { return }
        for frame in frames {
            handleLine(frame)
        }
    }

    private static func drainStderr(_ reader: FileHandle) {
        DispatchQueue.global(qos: .utility).async {
            var raw = [UInt8](repeating: 0, count: 4096)
            while Darwin.read(reader.fileDescriptor, &raw, raw.count) > 0 {}
        }
    }

    private func handleLine(_ lineData: Data) {
        guard let envelope = try? JSONDecoder().decode(RPCGenericEnvelope.self, from: lineData) else {
            return
        }
        if let id = envelope.id, let request = pending.removeValue(forKey: id) {
            request.timeout.cancel()
            let cont = request.continuation
            if let err = envelope.error {
                if (-32099 ... -32000).contains(err.code), let details = err.data {
                    cont.resume(throwing: IPCClientError.remoteFailure(code: err.code, details: details))
                } else {
                    cont.resume(throwing: IPCClientError.remoteError(code: err.code, message: err.message))
                }
            } else {
                cont.resume(returning: lineData)
            }
        } else if envelope.method == "devices.changed" {
            deviceContinuation?.yield(())
        } else if envelope.method == "job.progress",
                  let progress = try? JSONDecoder().decode(JobProgressEnvelope.self, from: lineData) {
            for cont in notificationContinuations.values {
                cont.yield(progress.params)
            }
        }
    }

    nonisolated public func terminateChildSynchronously() {
        let process = childProcess.withLock { current -> Process? in
            let process = current
            current = nil
            return process
        }
        if let process, process.isRunning {
            process.terminate()
        }
    }

    private func handleWriteFailure(generation: UInt64, requestID: Int) {
        guard generation == connectionID else { return }
        failRequest(requestID, error: IPCClientError.writeFailed)
        disconnect()
    }

    private func handleEOF(generation: UInt64) {
        guard generation == connectionID else { return }
        disconnect()
    }

    internal func updateAppleChallenge(isPending: Bool) {
        if isPending {
            // Start only once. Asking for another SMS does not extend the daemon's challenge.
            if appleChallengeDeadline == nil {
                appleChallengeDeadline = ContinuousClock.now.advanced(by: .seconds(300))
            }
        } else {
            appleChallengeDeadline = nil
        }
    }

    private func handleRequestTimeout(_ id: Int) {
        guard let request = pending[id] else { return }
        let challengePending = appleChallengeDeadline.map { $0 > ContinuousClock.now } ?? false
        let otherAuthInProgress = pending.contains { $0.key != id && $0.value.isAppleAuth }
        failRequest(id, error: IPCClientError.requestTimedOut)
        // Requests on this connection are processed in order. A queued request can
        // hit its deadline while the daemon is still waiting on Apple.
        if !otherAuthInProgress && (request.isAppleAuth || !challengePending) {
            disconnect()
        }
    }

    private func failRequest(_ id: Int, error: any Error) {
        guard let request = pending.removeValue(forKey: id) else { return }
        request.timeout.cancel()
        request.continuation.resume(throwing: error)
    }

    private static func openUnixSocket(path: String) throws -> Int32 {
        let utf8 = Array(path.utf8)
        guard utf8.count < 104 else {
            throw IPCClientError.socketPathTooLong
        }
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw IPCClientError.connectFailed(errno)
        }

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &addr.sun_path) { rawBuf in
            for (idx, byte) in utf8.enumerated() {
                rawBuf[idx] = byte
            }
            rawBuf[utf8.count] = 0
        }

        let result = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if result != 0 {
            let err = errno
            Darwin.close(fd)
            throw IPCClientError.connectFailed(err)
        }
        var uid: uid_t = 0
        var gid: gid_t = 0
        guard Darwin.getpeereid(fd, &uid, &gid) == 0, uid == Darwin.geteuid() else {
            Darwin.close(fd)
            throw IPCClientError.connectFailed(EACCES)
        }
        var enabled: Int32 = 1
        guard Darwin.setsockopt(
            fd, SOL_SOCKET, SO_NOSIGPIPE, &enabled, socklen_t(MemoryLayout<Int32>.size)
        ) == 0 else {
            let err = errno
            Darwin.close(fd)
            throw IPCClientError.connectFailed(err)
        }
        return fd
    }
}
