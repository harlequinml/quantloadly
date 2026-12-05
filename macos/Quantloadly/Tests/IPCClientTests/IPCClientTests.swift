import Foundation
import QuantloadlyIPC
import Testing

// Keep the IPC latency measurement isolated from the suite's large-frame and daemon tests.
@Suite("QuantloadlyIPC End-to-End Tests", .serialized)
struct IPCClientTests {
    @Test("Remote Anisette requires a current explicit opt-in")
    func remoteAnisetteDefault() throws {
        let decoder = JSONDecoder()
        let encoder = JSONEncoder()
        #expect(!AppSettingsDTO().remoteConsentAccepted)

        let accepted = AppSettingsDTO(remoteConsentAccepted: true)
        #expect(try decoder.decode(AppSettingsDTO.self, from: encoder.encode(accepted)).remoteConsentAccepted)

        let legacy = Data(#"{"remote_consent_accepted":true,"remote_consent_revision":1}"#.utf8)
        #expect(try !decoder.decode(AppSettingsDTO.self, from: legacy).remoteConsentAccepted)
        let migrated = try decoder.decode(AppSettingsDTO.self, from: legacy)
        #expect(try !decoder.decode(AppSettingsDTO.self, from: encoder.encode(migrated)).remoteConsentAccepted)
    }

    private static func daemonBinaryPath() throws -> String {
        if let env = ProcessInfo.processInfo.environment["QUANTLOADLYD_BIN"], !env.isEmpty {
            return env
        }
        let candidate = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // IPCClientTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // Quantloadly
            .deletingLastPathComponent() // macos
            .deletingLastPathComponent() // repo root
            .appendingPathComponent("target/debug/quantloadlyd")
            .path
        return candidate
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
        proc.standardError = Pipe()
        try proc.run()

        let deadline = Date().addingTimeInterval(3.0)
        while !FileManager.default.fileExists(atPath: socketPath) && Date() < deadline {
            Thread.sleep(forTimeInterval: 0.01)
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

    @Test("The bundled daemon inherits HOME when no environment is supplied")
    func stdioInheritsHome() async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        /usr/bin/printenv HOME >/dev/null || exit 1
        IFS= read -r request
        printf '%s\\n' '{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"version":"fixture","pid":1,"transport":"stdio"}}'
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }

        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .seconds(2))
        let hello = try await client.hello()
        #expect(hello.transport == "stdio")
        await client.disconnect()
    }

    @Test("Unix socket daemon.hello round-trip and latency")
    func unixSocketHelloAndLatency() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let sock = directory.appendingPathComponent("d.sock").path
        let proc = try Self.spawnSocketDaemon(socketPath: sock, idleTimeoutSecs: 5)
        defer {
            if proc.isRunning { proc.terminate() }
            try? FileManager.default.removeItem(atPath: sock)
        }

        let client = IPCClient(mode: .unixSocket(path: sock))
        var samplesMs: [Double] = []
        for _ in 0..<20 {
            let start = ContinuousClock.now
            let hello = try await client.hello()
            let elapsed = ContinuousClock.now - start
            #expect(hello.protocolVersion == 1)
            #expect(hello.transport == "unix_socket")
            let ms = Double(elapsed.components.seconds) * 1000.0
                + Double(elapsed.components.attoseconds) / 1e15
            samplesMs.append(ms)
        }
        samplesMs.sort()
        let p50 = samplesMs[samplesMs.count / 2]
        let p95 = samplesMs[Int(Double(samplesMs.count) * 0.95)]
        #expect(p95 < 50.0, "IPC p95 latency was \(p95)ms (p50=\(p50)ms)")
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
        let jobId = try await client.startDemoStream(steps: 30, stepDelayMs: 40)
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

    @Test("Automatic reconnect after daemon restart and idle timeout exit")
    func reconnectAndIdleExit() async throws {
        let directory = try makeSocketDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let sock = directory.appendingPathComponent("d.sock").path
        let proc1 = try Self.spawnSocketDaemon(socketPath: sock, idleTimeoutSecs: 5)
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
        #expect(!proc2.isRunning)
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
            appleId: "fixture@example.invalid", password: "fixture", savePassword: false, preferSms: true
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
