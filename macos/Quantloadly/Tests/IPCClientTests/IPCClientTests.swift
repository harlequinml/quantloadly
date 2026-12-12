import Foundation
@testable import QuantloadlyIPC
import Testing

@Suite("QuantloadlyIPC End-to-End Tests", .serialized, .timeLimit(.minutes(1)))
struct IPCClientTests {
    @Test("Remote Anisette defaults on and preserves saved permissions")
    func remoteAnisetteDefault() throws {
        let decoder = JSONDecoder()
        let encoder = JSONEncoder()
        let defaults = AppSettingsDTO()
        #expect(defaults.remoteConsentAccepted)
        #expect(try decoder.decode(AppSettingsDTO.self, from: encoder.encode(defaults)).remoteConsentAccepted)

        let disabled = AppSettingsDTO(remoteConsentAccepted: false)
        #expect(try !decoder.decode(AppSettingsDTO.self, from: encoder.encode(disabled)).remoteConsentAccepted)

        let missing = Data(#"{"remote_consent_revision":2}"#.utf8)
        #expect(try !decoder.decode(AppSettingsDTO.self, from: missing).remoteConsentAccepted)

        let legacy = Data(#"{"remote_consent_accepted":true,"remote_consent_revision":1}"#.utf8)
        #expect(try !decoder.decode(AppSettingsDTO.self, from: legacy).remoteConsentAccepted)
        let migrated = try decoder.decode(AppSettingsDTO.self, from: legacy)
        #expect(try !decoder.decode(AppSettingsDTO.self, from: encoder.encode(migrated)).remoteConsentAccepted)
    }

    @Test("Refresh threshold defaults to 120 hours and preserves saved values")
    func refreshThresholdDefault() throws {
        let decoder = JSONDecoder()
        let encoder = JSONEncoder()
        let defaults = AppSettingsDTO()
        #expect(defaults.refreshWindowHours == 120)
        #expect(try decoder.decode(AppSettingsDTO.self, from: encoder.encode(defaults)).refreshWindowHours == 120)

        let missing = Data("{}".utf8)
        #expect(try decoder.decode(AppSettingsDTO.self, from: missing).refreshWindowHours == 120)

        let custom = Data(#"{"refresh_window_hours":48}"#.utf8)
        #expect(try decoder.decode(AppSettingsDTO.self, from: custom).refreshWindowHours == 48)
    }

    private static func daemonBinaryPath() throws -> String {
        if let env = ProcessInfo.processInfo.environment["QUANTLOADLYD_BIN"], !env.isEmpty {
            return env
        }
        return URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // IPCClientTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // Quantloadly
            .deletingLastPathComponent() // macos
            .deletingLastPathComponent() // repo root
            .appendingPathComponent("target/debug/quantloadlyd")
            .path
    }

    private static func spawnSocketDaemon(socketPath: String, idleTimeoutSecs: Int = 5) throws -> Process {
        let bin = try daemonBinaryPath()
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = [
            "serve",
            "--socket", socketPath,
            "--idle-timeout-secs", "\(idleTimeoutSecs)"
        ]
        proc.environment = [
            "HOME": URL(fileURLWithPath: socketPath).deletingLastPathComponent().path,
            "PATH": "/usr/bin:/bin"
        ]
        proc.standardOutput = Pipe()
        let stderr = Pipe()
        proc.standardError = stderr
        try proc.run()

        let deadline = ContinuousClock.now + .seconds(3)
        while proc.isRunning && !FileManager.default.fileExists(atPath: socketPath) && ContinuousClock.now < deadline {
            Thread.sleep(forTimeInterval: 0.01)
        }
        guard proc.isRunning, FileManager.default.fileExists(atPath: socketPath) else {
            if proc.isRunning { proc.terminate() }
            proc.waitUntilExit()
            let details = String(bytes: stderr.fileHandleForReading.availableData, encoding: .utf8) ?? ""
            throw CocoaError(.fileNoSuchFile, userInfo: [NSLocalizedDescriptionKey: "Test daemon socket did not open. \(details)"])
        }
        return proc
    }

    private func makeSocketDirectory() throws -> URL {
        let directory = URL(fileURLWithPath: "/tmp", isDirectory: true)
            .appendingPathComponent("ql-socket-" + UUID().uuidString.prefix(8), isDirectory: true)
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700]
        )
        return directory
    }

    @Test("A new client can recover a terminal job and duplicate submission keeps the same ID")
    func reconnectJobStatus() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let sock = directory.appendingPathComponent("d.sock").path
        let proc = try Self.spawnSocketDaemon(socketPath: sock)
        defer { if proc.isRunning { proc.terminate() } }

        let first = IPCClient(mode: .unixSocket(path: sock))
        let jobId = UUID().uuidString.lowercased()
        let payload = try JSONSerialization.data(withJSONObject: [
            "client_job_id": jobId,
            "ipa_path": directory.appendingPathComponent("missing.ipa").path,
            "install_on_local_mac": false,
            "signing_mode": "export_ipa",
            "export_path": directory.appendingPathComponent("out.ipa").path,
            "export_signed": false,
            "auto_refresh": false,
            "ignore_preflight_errors": false,
            "upload_chunk_mb": 1,
            "recipe": [
                "enable_file_sharing": false, "remove_device_limitations": false,
                "support_older_ios": false, "remove_all_plugins": false,
                "remove_plugins": [], "info_plist_overrides": [:], "info_plist_removals": [],
                "inject_tweaks": []
            ]
        ])
        #expect(try await first.startJob(paramsJSON: payload) == jobId)
        await first.disconnect()

        let second = IPCClient(mode: .unixSocket(path: sock))
        var status = try await second.getJobStatus(id: jobId)
        for _ in 0..<40 where !status.terminal {
            try await Task.sleep(for: .milliseconds(25))
            status = try await second.getJobStatus(id: jobId)
        }
        #expect(status.terminal)
        #expect(status.stage == "failed")
        #expect(status.installationStarted == false)
        #expect(try await second.startJob(paramsJSON: payload) == jobId)
        #expect(try await second.getJobStatus(id: jobId) == status)
        await second.disconnect()
    }

    @Test("Stdio fallback daemon.hello round-trip")
    func stdioHello() async throws {
        let bin = try Self.daemonBinaryPath()
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let client = IPCClient(
            mode: .stdio(executablePath: bin),
            daemonEnvironment: ["HOME": directory.path, "PATH": "/usr/bin:/bin"]
        )
        let hello = try await client.hello()
        #expect(hello.protocolVersion == 1)
        #expect(hello.transport == "stdio")
        await client.disconnect()
    }

    @Test("Device subscriptions, installation inventory and per-app refresh use the same connection")
    func installationInventory() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let client = IPCClient(mode: .stdio(executablePath: try Self.daemonBinaryPath()),
                               daemonEnvironment: ["HOME": directory.path, "PATH": "/usr/bin:/bin"])
        #expect(try await client.hello().supportsInstallIdentity == true)
        _ = try await client.deviceChanges()
        let inventory = try await client.inventory()
        #expect(inventory.installations?.isEmpty == true)
        #expect(inventory.history?.isEmpty == true)
        let result = try await client.triggerRefreshNow(force: true, appId: "not-managed")
        #expect(result.started == false)
        #expect(result.waitingForDevice == false)
        await client.stopWatchingDevices()
        #expect(try await client.hello().protocolVersion == 1)
        await client.disconnect()
    }

    @Test("The private Unix socket supports repeated daemon.hello requests")
    func unixSocketHello() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let sock = directory.appendingPathComponent("d.sock").path
        let proc = try Self.spawnSocketDaemon(socketPath: sock, idleTimeoutSecs: 5)
        defer { if proc.isRunning { proc.terminate() } }

        let client = IPCClient(mode: .unixSocket(path: sock))
        let hello = try await client.hello()
        #expect(hello.protocolVersion == 1)
        #expect(hello.transport == "unix_socket")
        let attributes = try FileManager.default.attributesOfItem(atPath: sock)
        #expect((attributes[.posixPermissions] as? NSNumber)?.intValue == 0o600)
        let repeated = try await client.hello()
        #expect(repeated.pid == hello.pid)
        #expect(repeated.protocolVersion == hello.protocolVersion)
        let settings = try await client.getSettings()
        #expect(settings.anisetteServerLists?["sidestore"] == [
            "https://new.ani.sidestore.io", "https://ani.sidestore.io",
        ])
        #expect(settings.anisetteServerLists?["auto"] == settings.remoteServers)
        await client.disconnect()
    }

    @Test("Streaming progress notifications and job.cancel")
    func streamAndCancel() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let sock = directory.appendingPathComponent("d.sock").path
        let proc = try Self.spawnSocketDaemon(socketPath: sock, idleTimeoutSecs: 5)
        defer {
            if proc.isRunning { proc.terminate() }
            try? FileManager.default.removeItem(atPath: sock)
        }

        let client = IPCClient(mode: .unixSocket(path: sock))
        let stream = await client.notifications()
        struct DemoResponse: Decodable {
            let result: [String: String]
        }
        let raw = try await client.sendRawRequest(
            method: "spike.streamDemo", params: ["steps": 30, "step_delay_ms": 40]
        )
        let jobId = try #require(JSONDecoder().decode(DemoResponse.self, from: raw).result["job_id"])
        let cancelled = try await client.cancelJob(id: jobId)
        #expect(cancelled == true)

        var sawCancelled = false
        for await note in stream {
            if note.jobId == jobId && note.stage == "cancelled" && note.terminal {
                sawCancelled = true
                break
            }
        }
        #expect(sawCancelled)
        await client.disconnect()
    }

    @Test("The client reconnects after disconnect and the idle daemon exits cleanly")
    func reconnectAndIdleExit() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let sock = directory.appendingPathComponent("d.sock").path
        let proc1 = try Self.spawnSocketDaemon(socketPath: sock, idleTimeoutSecs: 5)
        defer { if proc1.isRunning { proc1.terminate() } }
        let client = IPCClient(mode: .unixSocket(path: sock))
        let h1 = try await client.hello()

        // Kill first daemon and restart second daemon on same socket with 1s idle timeout
        proc1.terminate()
        proc1.waitUntilExit()
        try? FileManager.default.removeItem(atPath: sock)

        let proc2 = try Self.spawnSocketDaemon(socketPath: sock, idleTimeoutSecs: 1)
        defer {
            if proc2.isRunning { proc2.terminate() }
            try? FileManager.default.removeItem(atPath: sock)
        }

        await client.disconnect()
        let h2 = try await client.hello()
        #expect(h1.pid != h2.pid)
        #expect(h2.protocolVersion == 1)

        // Disconnect and verify daemon exits cleanly after 1s idle timeout
        await client.disconnect()
        let deadline = Date().addingTimeInterval(3.0)
        while proc2.isRunning && Date() < deadline {
            try await Task.sleep(for: .milliseconds(50))
        }
        try #require(!proc2.isRunning)
        #expect(proc2.terminationReason == .exit)
        #expect(proc2.terminationStatus == 0)
    }
    @Test("Stdio EOF finishes subscriptions", .timeLimit(.minutes(1)))
    func stdioEOFFinishesStreams() async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        IFS= read -r request
        printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"version":"fixture","pid":1,"transport":"stdio"}}'
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }

        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .seconds(2))
        let notifications = await client.notifications()
        let hello = try await client.hello()
        #expect(hello.version == "fixture")
        var iterator = notifications.makeAsyncIterator()
        #expect(await iterator.next() == nil)
        await client.disconnect()
    }

    @Test("Request deadline closes a stalled transport", .timeLimit(.minutes(1)))
    func requestDeadlineClosesTransport() async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        while IFS= read -r request; do :; done
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }

        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .milliseconds(150))
        let notifications = await client.notifications()
        do {
            _ = try await client.hello()
            Issue.record("Expected request timeout")
        } catch IPCClientError.requestTimedOut {}
        var iterator = notifications.makeAsyncIterator()
        #expect(await iterator.next() == nil)
    }

    @Test("Queued IPC timeouts preserve the SMS challenge", .timeLimit(.minutes(1)))
    func queuedTimeoutsPreserveSMSChallenge() async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        IFS= read -r login || exit 1
        : > "$0.ready"
        IFS= read -r background || exit 1
        sleep 1
        printf '%s\\n' '{"jsonrpc":"2.0","id":1,"result":{"status":"needs_2fa","session_id":"fixture","method":"sms"}}'
        IFS= read -r background || exit 1
        IFS= read -r submit || exit 1
        case "$submit" in
            *accounts.submit2fa*fixture*|*fixture*accounts.submit2fa*)
                printf '%s\\n' '{"jsonrpc":"2.0","id":4,"result":{"status":"authenticated"}}'
                ;;
            *) exit 1 ;;
        esac
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }
        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .milliseconds(200))
        async let login = client.loginAppleID(
            appleId: "fixture@example.invalid", password: "fixture", preferSms: true
        )
        for _ in 0..<100 {
            if FileManager.default.fileExists(atPath: fixture.path + ".ready") { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        try #require(FileManager.default.fileExists(atPath: fixture.path + ".ready"))
        do {
            _ = try await client.hello()
            Issue.record("Expected queued request timeout")
        } catch IPCClientError.requestTimedOut {}
        let session = try await login
        #expect(session.method == "sms")

        do {
            _ = try await client.hello()
            Issue.record("Expected background request timeout while waiting for SMS")
        } catch IPCClientError.requestTimedOut {}
        let result = try await client.submitApple2FA(sessionId: "fixture", code: "123456")
        #expect(result.status == "authenticated")
        await client.disconnect()
    }

    @Test("Hello rejects an incompatible protocol")
    func helloRejectsIncompatibleProtocol() async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        IFS= read -r request
        printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocol":77,"version":"fixture","pid":1,"transport":"stdio"}}'
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }

        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .seconds(2))
        do {
            _ = try await client.hello()
            Issue.record("Expected incompatible protocol error")
        } catch IPCClientError.protocolVersionMismatch(let version) {
            #expect(version == 77)
        }
    }

    @Test("Structured daemon errors retain retryability and raw code")
    func structuredDaemonError() async throws {
        let response = [
            #"{"jsonrpc":"2.0","id":1,"error":{"code":-32040,"message":"Try again later","data":{"#,
            #""code":"APPLE_GRAND_SLAM_UNAVAILABLE","raw_code":"503","message":"Try again later","retryable":true}}}"#
        ].joined()
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        IFS= read -r request
        printf '%s\n' '\(response)'
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }

        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .seconds(2))
        do {
            _ = try await client.hello()
            Issue.record("Expected an application error")
        } catch IPCClientError.remoteFailure(let code, let details) {
            #expect(code == -32040)
            #expect(details.rawCode == "503")
            #expect(details.retryable)
        }
    }

    @Test(
        "Response framing preserves payload across read boundaries and enforces the byte limit",
        arguments: [4095, 4096, 4097, 8192, 8 * 1024 * 1024, 8 * 1024 * 1024 + 1]
    )
    func responseFraming(frameBytes: Int) async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        IFS= read -r request || exit 1
        exec /bin/cat "${0%/*}/response"
        """)
        let directory = fixture.deletingLastPathComponent()
        defer { try? FileManager.default.removeItem(at: directory) }

        let prefix = #"{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"pid":1,"transport":"stdio","version":""#
        let suffix = #""}}"#
        let versionLength = frameBytes - prefix.utf8.count - suffix.utf8.count
        let version = String(repeating: "v", count: versionLength)
        try Data(("\n" + prefix + version + suffix + "\n").utf8).write(
            to: directory.appendingPathComponent("response")
        )
        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .seconds(5))
        if frameBytes <= 8 * 1024 * 1024 {
            let hello = try await client.hello()
            #expect(hello.version == version)
        } else {
            do {
                _ = try await client.hello()
                Issue.record("Expected oversized response to close the transport")
            } catch IPCClientError.disconnected {}
        }
        await client.disconnect()
    }

    private func makeStdioFixture(_ script: String) throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("ql-stdio-" + UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        let executable = directory.appendingPathComponent("fixture")
        try Data(script.utf8).write(to: executable)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: executable.path)
        return executable
    }

}
