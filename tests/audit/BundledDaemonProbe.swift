import Darwin
import Foundation

private struct ProbeFailure: LocalizedError {
    let errorDescription: String?

    init(_ message: String) {
        errorDescription = message
    }
}

@main
enum BundledDaemonProbe {
    static func main() async {
        do {
            try await run()
        } catch {
            FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
            exit(1)
        }
    }

    static func run() async throws {
        let arguments = CommandLine.arguments
        guard arguments.count == 5,
              let interval = Int(arguments[4]) else {
            throw ProbeFailure("Expected daemon path, private home, operation and test interval")
        }
        let parent = ProcessInfo.processInfo.environment
        guard let parentHome = parent["HOME"], let parentTemp = parent["TMPDIR"] else {
            throw ProbeFailure("Missing private probe environment")
        }
        let home = arguments[2]
        let temp = home + "/tmp"
        let inherited = home == parentHome
        guard !inherited || temp == parentTemp else {
            throw ProbeFailure("Unexpected inherited TMPDIR")
        }
        let override = inherited ? nil : ["HOME": home, "TMPDIR": temp, "PATH": "/usr/bin:/bin"]
        let client = IPCClient(
            mode: .stdio(executablePath: arguments[1]),
            requestTimeout: .seconds(3),
            daemonEnvironment: override
        )
        let childPID: Int
        do {
            let hello = try await client.hello()
            childPID = hello.pid
            guard hello.protocolVersion == 1, hello.transport == "stdio" else {
                throw ProbeFailure("The bundled daemon returned an unexpected handshake")
            }
            try checkProcessEnvironment(pid: hello.pid, home: home, temp: temp)
            try await checkPairingConfirmation(client)
            var settings = try await client.getSettings()
            if arguments[3] == "write" {
                guard settings.refreshWindowHours == 120 else {
                    throw ProbeFailure("Expected default refresh threshold of 120 hours")
                }
                settings.refreshIntervalMinutes = interval
                try await client.setSettings(settings)
            }
            let saved = try await client.getSettings()
            guard saved.refreshIntervalMinutes == interval, saved.refreshWindowHours == 120 else {
                throw ProbeFailure("Unexpected persisted settings marker")
            }
            print("protocol=\(hello.protocolVersion) transport=\(hello.transport) version=\(hello.version)")
        } catch {
            await client.disconnect()
            throw error
        }
        await client.disconnect()
        let deadline = ContinuousClock.now + .seconds(2)
        while kill(pid_t(childPID), 0) == 0 {
            guard ContinuousClock.now < deadline else {
                throw ProbeFailure("The bundled daemon remained live after disconnect")
            }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    static func checkPairingConfirmation(_ client: IPCClient) async throws {
        do {
            _ = try await client.exportPairingFile(udid: "fixture-device", confirmed: false)
            throw ProbeFailure("The daemon accepted an unconfirmed pairing export")
        } catch IPCClientError.remoteError(let code, let message) {
            guard code == -32602, message == "Pairing export requires explicit confirmation" else {
                throw ProbeFailure("Unexpected response for unconfirmed pairing export")
            }
        }
    }

    static func checkProcessEnvironment(pid: Int, home: String, temp: String) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/ps")
        process.arguments = ["eww", "-p", String(pid), "-o", "command="]
        let pipe = Pipe()
        process.standardOutput = pipe
        try process.run()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        let fields = String(decoding: data, as: UTF8.self).split(whereSeparator: \.isWhitespace)
        guard process.terminationStatus == 0,
              fields.contains("HOME=\(home)"), fields.contains("TMPDIR=\(temp)") else {
            throw ProbeFailure("The Rust daemon did not receive its assigned HOME and TMPDIR")
        }
    }
}
