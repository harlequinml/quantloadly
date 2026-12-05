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

    func run(
        binaryPath: String, arguments: [String], timeout: TimeInterval, trackAsRefresh: Bool = false
    ) async -> Output {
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
                    let stderr = Data(error.localizedDescription.utf8.prefix(4096))
                    continuation.resume(returning: Output(status: nil, stdout: Data(), stderr: stderr, timedOut: false))
                    return
                }
                if trackAsRefresh {
                    self?.activeRefresh.withLock { $0 = proc }
                }
                let readers = DispatchGroup()
                let stdout = Self.capture(outPipe.fileHandleForReading, limit: 8 * 1024 * 1024, group: readers)
                let stderr = Self.capture(errPipe.fileHandleForReading, limit: 4096, group: readers)
                let timedOut = exited.wait(timeout: .now() + timeout) == .timedOut
                if timedOut, proc.isRunning {
                    proc.terminate()
                    let graceSeconds = trackAsRefresh ? 15 : 2
                    if exited.wait(timeout: .now() + .seconds(graceSeconds)) == .timedOut, proc.isRunning {
                        _ = Darwin.kill(proc.processIdentifier, SIGKILL)
                    }
                }
                _ = readers.wait(timeout: .now() + 2)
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
    }

    private static func capture(
        _ handle: FileHandle, limit: Int, group: DispatchGroup
    ) -> OSAllocatedUnfairLock<Data> {
        let captured = OSAllocatedUnfairLock(initialState: Data())
        group.enter()
        DispatchQueue.global(qos: .utility).async {
            defer { group.leave() }
            while let chunk = try? handle.read(upToCount: 4096), !chunk.isEmpty {
                captured.withLock { data in
                    data.append(contentsOf: chunk.prefix(limit - data.count))
                }
            }
        }
        return captured
    }
}
