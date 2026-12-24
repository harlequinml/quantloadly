import Darwin
import Foundation
import os

extension AppViewModel {
    /// The socket that launchd holds for the daemon, if the agent is registered.
    static func resolveLaunchdSocketPath() -> String? {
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
}
