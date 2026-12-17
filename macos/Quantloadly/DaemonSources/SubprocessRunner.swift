import Darwin
import Foundation
import os

final class SubprocessRunner: Sendable {
    struct Output: Sendable {
        let status: Int32?
        let stdout: Data
        let stderr: Data
        let timedOut: Bool
    }

    private let activeRefresh = OSAllocatedUnfairLock<Process?>(initialState: nil)

    func terminateActiveRefresh() {
        activeRefresh.withLock { current in
            if let current, current.isRunning {
                current.terminate()
            }
            current = nil
        }
    }

    private static let stderrTailBytes = 16 * 1024

    func run(
        binaryPath: String, arguments: [String], timeout: TimeInterval, trackAsRefresh: Bool = false
    ) async -> Output {
        let currentProcess = OSAllocatedUnfairLock<Process?>(initialState: nil)
        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                DispatchQueue.global(qos: .utility).async { [weak self] in
                    let proc = Process()
                    proc.executableURL = URL(fileURLWithPath: binaryPath)
                    proc.arguments = arguments
                    let outPipe = Pipe()
                    let errPipe = Pipe()
                    proc.standardOutput = outPipe
                    proc.standardError = errPipe
                    let exited = DispatchSemaphore(value: 0)
                    proc.terminationHandler = { _ in exited.signal() }
                    do {
                        try proc.run()
                    } catch {
                        let stderr = Data(error.localizedDescription.utf8.prefix(Self.stderrTailBytes))
                        continuation.resume(returning: Output(status: nil, stdout: Data(), stderr: stderr, timedOut: false))
                        return
                    }
                    currentProcess.withLock { $0 = proc }
                    if trackAsRefresh {
                        self?.activeRefresh.withLock { $0 = proc }
                    }
                    let readers = DispatchGroup()
                    let stdout = Self.capture(outPipe.fileHandleForReading, limit: 8 * 1024 * 1024, keepTail: false, group: readers)
                    let stderr = Self.capture(errPipe.fileHandleForReading, limit: Self.stderrTailBytes, keepTail: true, group: readers)
                    let timedOut = exited.wait(timeout: .now() + timeout) == .timedOut
                    if timedOut { Self.stop(proc, exited: exited, graceSeconds: trackAsRefresh ? 15 : 2) }
                    _ = readers.wait(timeout: .now() + .seconds(2))
                    currentProcess.withLock { $0 = nil }
                    if trackAsRefresh {
                        self?.activeRefresh.withLock { current in
                            if current === proc { current = nil }
                        }
                    }
                    continuation.resume(returning: Output(
                        status: proc.isRunning ? nil : proc.terminationStatus,
                        stdout: stdout.withLock { $0 }, stderr: stderr.withLock { $0 }, timedOut: timedOut
                    ))
                }
            }
        } onCancel: {
            currentProcess.withLock { proc in
                if let proc, proc.isRunning {
                    proc.terminate()
                }
            }
        }
    }

    private static func stop(_ proc: Process, exited: DispatchSemaphore, graceSeconds: Int) {
        guard proc.isRunning else { return }
        proc.terminate()
        if exited.wait(timeout: .now() + .seconds(graceSeconds)) == .timedOut, proc.isRunning {
            _ = Darwin.kill(proc.processIdentifier, SIGKILL)
            _ = exited.wait(timeout: .now() + .seconds(2))
        }
    }

    private static func capture(
        _ handle: FileHandle, limit: Int, keepTail: Bool, group: DispatchGroup
    ) -> OSAllocatedUnfairLock<Data> {
        let captured = OSAllocatedUnfairLock(initialState: Data())
        group.enter()
        DispatchQueue.global(qos: .utility).async {
            defer { group.leave() }
            while let chunk = try? handle.read(upToCount: 4096), !chunk.isEmpty {
                captured.withLock { data in
                    if keepTail {
                        data.append(chunk)
                        if data.count > limit {
                            data.removeFirst(data.count - limit)
                        }
                    } else if data.count < limit {
                        data.append(contentsOf: chunk.prefix(limit - data.count))
                    }
                }
            }
        }
        return captured
    }
}
