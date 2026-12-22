import Foundation
@testable import QuantloadlyIPC
import Testing

extension IPCClientTests {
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

    @Test("A slow request keeps the stdio daemon while a job runs", .timeLimit(.minutes(1)))
    func requestDeadlineKeepsStdioDaemonDuringJob() async throws {
        let fixture = try makeStdioFixture("""
        #!/bin/sh
        progress() {
            printf '{"jsonrpc":"2.0","method":"job.progress","params":{"job_id":"j1","stage":"%s","percent":90,' "$1"
            printf '"message":"fixture","terminal":%s}}\\n' "$2"
        }
        IFS= read -r start || exit 1
        progress installing false
        printf '%s\\n' '{"jsonrpc":"2.0","id":1,"result":{"job_id":"j1"}}'
        IFS= read -r stalled || exit 1
        IFS= read -r ping || exit 1
        progress completed true
        while IFS= read -r request; do :; done
        """)
        defer { try? FileManager.default.removeItem(at: fixture.deletingLastPathComponent()) }

        let client = IPCClient(mode: .stdio(executablePath: fixture.path), requestTimeout: .seconds(1))
        var progress = await client.notifications().makeAsyncIterator()
        #expect(try await client.startJob(paramsJSON: Data("{}".utf8)) == "j1")
        #expect(await progress.next()?.stage == "installing")
        do {
            _ = try await client.listInstalledDeviceApps(udid: "fixture")
            Issue.record("Expected request timeout")
        } catch IPCClientError.requestTimedOut {}

        // The daemon still answers on the same connection, so the job result arrives.
        async let ping: Void = {
            do { _ = try await client.hello() } catch {}
        }()
        #expect(await progress.next()?.stage == "completed")
        await ping
        // With no job left, a stalled transport is closed again.
        #expect(await progress.next() == nil)
    }

    func makeStdioFixture(_ script: String) throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("ql-stdio-" + UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        let executable = directory.appendingPathComponent("fixture")
        try Data(script.utf8).write(to: executable)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: executable.path)
        return executable
    }

}
