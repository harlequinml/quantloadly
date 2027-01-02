import Foundation
@testable import QuantloadlyDesktop
@testable import QuantloadlyIPC
import Testing

/// Runs the daemon as a real launchd job with its own label, home folder and socket.
/// The installed app and its services are not touched, and no device is looked for.
@Suite("Background service", .serialized, .timeLimit(.minutes(1)))
@MainActor
struct BackgroundServiceTests {
    private struct Service {
        let root: URL
        let label: String
        let daemon: String
        var socket: String { root.appendingPathComponent("s").path }
        var home: URL { root.appendingPathComponent("home", isDirectory: true) }

        init() throws {
            let id = UUID().uuidString.prefix(8)
            root = URL(fileURLWithPath: "/private/tmp/ql-agent-\(id)", isDirectory: true)
            label = "com.quantloadly.test.\(id)"
            daemon = ProcessInfo.processInfo.environment["QUANTLOADLYD_BIN"]
                ?? URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                .appendingPathComponent("../../../../target/debug/quantloadlyd").standardizedFileURL.path
            try FileManager.default.createDirectory(
                at: home, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
            )
            let plist: [String: Any] = [
                "Label": label,
                "ProgramArguments": [daemon, "serve", "--launchd-socket", "Test", "--idle-timeout-secs", "20"],
                "EnvironmentVariables": environment,
                "Sockets": ["Test": ["SockPathName": socket, "SockPathMode": 0o600]]
            ]
            let file = root.appendingPathComponent("job.plist")
            try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0).write(to: file)
            #expect(try Self.launchctl("bootstrap", "gui/\(getuid())", file.path) == 0)
        }

        var environment: [String: String] {
            ["HOME": home.path, "PATH": "/usr/bin:/bin", "USBMUXD_SOCKET_ADDRESS": "UNIX:\(root.path)/no-usbmuxd"]
        }

        func client(fallback: Bool = false) -> IPCClient {
            IPCClient(
                mode: .unixSocket(path: socket), fallbackExecutable: fallback ? daemon : nil,
                daemonEnvironment: environment
            )
        }

        /// Ends the service the way **Unregister** does: the socket is gone as well.
        func unregister() throws {
            _ = try Self.launchctl("bootout", "gui/\(getuid())/\(label)")
            try? FileManager.default.removeItem(atPath: socket)
        }

        func remove() {
            try? unregister()
            try? FileManager.default.removeItem(at: root)
        }

        private static func launchctl(_ arguments: String...) throws -> Int32 {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
            process.arguments = arguments
            process.standardError = FileHandle.nullDevice
            try process.run()
            process.waitUntilExit()
            return process.terminationStatus
        }

        func makeIPA() throws -> URL {
            let app = root.appendingPathComponent("Payload/Demo.app", isDirectory: true)
            try FileManager.default.createDirectory(at: app, withIntermediateDirectories: true)
            let info: [String: Any] = [
                "CFBundleIdentifier": "com.example.demo", "CFBundleExecutable": "Demo", "CFBundleName": "Demo",
                "CFBundleShortVersionString": "1.0", "CFBundleVersion": "1", "MinimumOSVersion": "15.0",
                "CFBundlePackageType": "APPL"
            ]
            try PropertyListSerialization.data(fromPropertyList: info, format: .binary, options: 0)
                .write(to: app.appendingPathComponent("Info.plist"))
            // An empty arm64 executable: a Mach-O header without load commands.
            let header: [UInt32] = [0xfeed_facf, 0x0100_000c, 0, 2, 0, 0, 0, 0]
            try header.withUnsafeBytes { Data($0) }.write(to: app.appendingPathComponent("Demo"))
            let ipa = root.appendingPathComponent("Demo app.ipa")
            let zip = Process()
            zip.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
            zip.arguments = ["-c", "-k", "--keepParent", root.appendingPathComponent("Payload").path, ipa.path]
            try zip.run()
            zip.waitUntilExit()
            return ipa
        }
    }

    @Test
    func theAppTalksToTheServiceAndRecoversItsExport() async throws {
        let service = try Service()
        defer { service.remove() }
        let pending = service.root.appendingPathComponent("gui/pending")
        let ipa = try service.makeIPA()
        let destination = service.root.appendingPathComponent("My export.ipa")
        try Data("old".utf8).write(to: destination)
        let id = UUID().uuidString.lowercased()

        // The launch that starts the job.
        let first = AppViewModel(pendingJobFile: pending)
        let client = service.client()
        first.client = client
        let hello = try await client.hello()
        #expect(hello.transport == "launchd_socket")
        #expect(!client.ownsDaemon)
        await first.inspectIPA(url: ipa)
        #expect(first.errorBanner == nil)
        #expect(first.preflight?.bundleId == "com.example.demo")
        #expect(first.selectedIPAPath == ipa.path)

        first.signingMode = .exportIpa
        first.exportSigned = false
        let params = first.buildJobParams(ipaPath: ipa.path, exportPath: destination.path, jobID: id)
        let handedOver = try await first.handOverFiles(params, jobID: id)
        let folder = first.agentFiles.root.appendingPathComponent(id).path
        for key in ["ipa_path", "export_path"] {
            #expect((handedOver[key] as? String)?.hasPrefix(folder + "/") == true)
        }
        _ = try await client.startJob(paramsJSON: JSONSerialization.data(withJSONObject: handedOver))
        // The app quits. The service goes on.
        await client.disconnect()

        let second = AppViewModel(pendingJobFile: pending)
        second.client = service.client()
        second.markJobForRecovery(id)
        second.reconnectToJob()
        for _ in 0..<200 where second.finishedJob == nil && second.failedJob == nil {
            try await Task.sleep(for: .milliseconds(50))
        }
        #expect(second.failedJob == nil)
        #expect(second.finishedJob?.file == destination)
        #expect(second.finishedJob?.message == destination.path)
        #expect(try Data(contentsOf: destination).starts(with: Data("PK".utf8)))
        #expect(!FileManager.default.fileExists(atPath: folder))
        #expect(!second.isJobBusy)
        await second.client?.disconnect()
    }

    @Test
    func removingTheServiceLeavesAWorkingApp() async throws {
        let service = try Service()
        defer { service.remove() }
        let client = service.client(fallback: true)
        #expect(try await client.hello().transport == "launchd_socket")
        try service.unregister()
        for _ in 0..<100 {
            if (try? await client.hello().transport) == "stdio" { break }
            try await Task.sleep(for: .milliseconds(50))
        }
        #expect(try await client.hello().transport == "stdio")
        #expect(client.ownsDaemon)
        await client.disconnect()
        #expect(!client.ownsDaemon)
    }

    @Test
    func onlyTheUserAndRootAreTrusted() {
        #expect(IPCClient.isTrustedPeer(getuid()))
        #expect(IPCClient.isTrustedPeer(0))
        #expect(!IPCClient.isTrustedPeer(getuid() + 1))
    }

    @Test
    func copiesAreCompleteOrAbsent() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ql-files-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let files = AgentFiles(root: root.appendingPathComponent("files"))
        var sources: [String] = []
        for name in ["a", "b"] {
            let folder = root.appendingPathComponent(name)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try Data(name.utf8).write(to: folder.appendingPathComponent("same.dylib"))
            sources.append(folder.appendingPathComponent("same.dylib").path)
        }
        let copies = try files.copy(sources + [sources[0]], for: "job")
        #expect(copies.count == 2)
        for (source, text) in zip(sources, ["a", "b"]) {
            let copy = try #require(copies[source])
            #expect(copy.hasSuffix("/same.dylib"))
            #expect(try String(contentsOfFile: copy, encoding: .utf8) == text)
        }
        #expect(throws: (any Error).self) { try files.copy([sources[0], "/nonexistent/x.ipa"], for: "broken") }
        #expect(!FileManager.default.fileExists(atPath: files.root.appendingPathComponent("broken").path))
        #expect(FileManager.default.fileExists(atPath: sources[0]))
    }

    @Test
    func aDaemonOfTheAppGetsTheOriginalFiles() async throws {
        let model = AppViewModel(pendingJobFile: FileManager.default.temporaryDirectory.appendingPathComponent("ql-none/p"))
        model.client = IPCClient(mode: .stdio(executablePath: "/usr/bin/false"))
        let given = model.buildJobParams(ipaPath: "/a.ipa", exportPath: "/b.ipa", jobID: "x")
        let result = try await model.handOverFiles(given, jobID: "x")
        #expect(result["ipa_path"] as? String == "/a.ipa")
        #expect(result["export_path"] as? String == "/b.ipa")
    }
}
