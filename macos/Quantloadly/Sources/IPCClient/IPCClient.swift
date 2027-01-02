import Darwin
import Foundation
import os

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

    private var mode: IPCTransportMode
    /// The daemon to start when the socket is gone, because the user removed the service.
    private let fallbackExecutable: String?
    /// Whether the daemon may be the one that launchd starts. macOS checks its access to files
    /// separately from the app.
    nonisolated public let usesBackgroundService: Bool
    private let requestTimeout: Duration
    private let daemonEnvironment: [String: String]?
    private var nextId: Int = 1
    private var connectionID: UInt64 = 0
    private var writeHandle: FileHandle?
    private var writerQueue: DispatchQueue?
    private let childProcess = OSAllocatedUnfairLock<Process?>(initialState: nil)
    private var pending: [Int: PendingRequest] = [:]
    private var appleChallengeDeadline: ContinuousClock.Instant?
    /// Jobs that reported progress on this connection and have not finished yet.
    private var runningJobs: Set<String> = []
    private var deviceContinuation: AsyncStream<Void>.Continuation?
    private var notificationContinuations: [UUID: AsyncStream<JobProgressNotification>.Continuation] = [:]

    public init(
        mode: IPCTransportMode,
        fallbackExecutable: String? = nil,
        requestTimeout: Duration = .seconds(45),
        daemonEnvironment: [String: String]? = nil
    ) {
        self.mode = mode
        self.fallbackExecutable = fallbackExecutable
        if case .unixSocket = mode { usesBackgroundService = true } else { usesBackgroundService = false }
        self.requestTimeout = requestTimeout
        self.daemonEnvironment = daemonEnvironment
    }

    deinit {
        if let writer = writeHandle {
            if case .unixSocket = mode {
                _ = Darwin.shutdown(writer.fileDescriptor, SHUT_RDWR)
            } else {
                try? writer.close()
            }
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
        do {
            try open()
        } catch {
            guard case .unixSocket = mode, let fallbackExecutable else { throw error }
            mode = .stdio(executablePath: fallbackExecutable)
            try open()
        }
    }

    private func open() throws {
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
        runningJobs.removeAll()
        if let writer = writeHandle {
            if case .unixSocket = mode {
                _ = Darwin.shutdown(writer.fileDescriptor, SHUT_RDWR)
            } else {
                try? writer.close()
            }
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
            var raw = [UInt8](repeating: 0, count: 32 * 1024)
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
            if progress.params.terminal {
                runningJobs.remove(progress.params.jobId)
            } else {
                runningJobs.insert(progress.params.jobId)
            }
            for cont in notificationContinuations.values {
                cont.yield(progress.params)
            }
        }
    }

    /// Whether the daemon is a child of this app and ends with it.
    nonisolated public var ownsDaemon: Bool {
        childProcess.withLock { $0?.isRunning == true }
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
        // Closing stdio stops the child daemon together with its installation.
        if case .stdio = mode, !runningJobs.isEmpty { return }
        // Disconnecting fails every request on this connection. Keep it while another
        // one still waits for Apple or the user has yet to enter a verification code.
        if !otherAuthInProgress && (request.isAppleAuth || !challengePending) {
            disconnect()
        }
    }

    private func failRequest(_ id: Int, error: any Error) {
        guard let request = pending.removeValue(forKey: id) else { return }
        request.timeout.cancel()
        request.continuation.resume(throwing: error)
    }

}
