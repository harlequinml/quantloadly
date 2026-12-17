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
