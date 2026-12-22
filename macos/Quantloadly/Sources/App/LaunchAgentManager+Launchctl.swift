import Foundation
import Darwin
import os

extension LaunchAgentManager {
    static func bootstrapAgent(label: String, plistURL: URL) throws {
        let result = try runLaunchctl(["bootstrap", guiDomain, plistURL.path])
        guard result.status != 0 else { return }
        let message = result.output.trimmingCharacters(in: .whitespacesAndNewlines)
        let lowered = message.lowercased()
        if result.status == 37
            || lowered.contains("already loaded")
            || lowered.contains("service already loaded")
            || isJobLoaded(label: label) {
            return
        }
        throw LaunchAgentManagerError.launchctlFailed(
            command: "bootstrap \(label)",
            status: result.status,
            message: message
        )
    }

    static func bootout(label: String) throws {
        let result = try runLaunchctl(["bootout", "\(guiDomain)/\(label)"])
        guard result.status != 0 else { return }
        let lowered = result.output.lowercased()
        if lowered.contains("could not find service")
            || lowered.contains("no such process")
            || lowered.contains("not found")
            || (result.status == 5 && !isJobLoaded(label: label)) {
            return
        }
        throw LaunchAgentManagerError.launchctlFailed(
            command: "bootout \(label)",
            status: result.status,
            message: result.output
        )
    }

    /// Checks `condition` up to `attempts` times and returns whether it became true.
    static func wait(attempts: Int, interval: TimeInterval, until condition: () -> Bool) -> Bool {
        for attempt in 0..<attempts {
            if attempt > 0 { Thread.sleep(forTimeInterval: interval) }
            if condition() { return true }
        }
        return false
    }

    static func isJobLoaded(label: String) -> Bool {
        guard let result = try? runLaunchctl(["print", "\(guiDomain)/\(label)"]) else {
            return false
        }
        return result.status == 0
    }

    static func runLaunchctl(_ arguments: [String]) throws -> (status: Int32, output: String) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = arguments
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        try process.run()
        let pid = process.processIdentifier
        let finished = OSAllocatedUnfairLock(initialState: false)
        let semaphore = DispatchSemaphore(value: 0)
        DispatchQueue.global(qos: .utility).async {
            if semaphore.wait(timeout: .now() + .seconds(10)) == .timedOut {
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
        return (process.terminationStatus, String(bytes: data, encoding: .utf8) ?? "")
    }

    // MARK: - Paths

    static var guiDomain: String {
        "gui/\(getuid())"
    }

    static var userLaunchAgentsDirectory: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/LaunchAgents", isDirectory: true)
    }

    static var appContentsDirectory: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents", isDirectory: true)
    }

    static var daemonExecutableURL: URL? {
        let url = appContentsDirectory.appendingPathComponent("MacOS/quantloadlyd")
        return FileManager.default.isExecutableFile(atPath: url.path) ? url : nil
    }

    static var helperExecutableURL: URL? {
        let url = appContentsDirectory
            .appendingPathComponent("Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon")
        return FileManager.default.isExecutableFile(atPath: url.path) ? url : nil
    }
}
