import CryptoKit
import Foundation
@testable import QuantloadlyDesktop
import Testing

/// Answers requests of its own session. Nothing reaches the network.
private final class StubServer: URLProtocol, @unchecked Sendable {
    struct Answer: Sendable { var status = 200; var body = Data() }
    private static let lock = NSLock()
    nonisolated(unsafe) private static var answers: [String: Answer] = [:]
    nonisolated(unsafe) private static var requests: [URLRequest] = []

    static func session() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [StubServer.self]
        return URLSession(configuration: configuration)
    }

    static func set(_ url: String, _ answer: Answer) { lock.withLock { answers[url] = answer } }

    static func requests(to url: String) -> [URLRequest] {
        lock.withLock { requests.filter { $0.url?.absoluteString == url } }
    }

    override static func canInit(with request: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let url = request.url, let answer = Self.lock.withLock({
            Self.requests.append(request)
            return Self.answers[url.absoluteString]
        }), let response = HTTPURLResponse(
            url: url, statusCode: answer.status, httpVersion: nil, headerFields: ["Content-Length": "\(answer.body.count)"]
        ) else {
            client?.urlProtocol(self, didFailWithError: URLError(.notConnectedToInternet))
            return
        }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: answer.body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// An installed app, a release with a newer one and the server that publishes it.
private struct World {
    let folder: URL
    let source: ReleaseSource
    var installed: URL { folder.appendingPathComponent("Applications/Quantloadly.app") }
    var installer: UpdateInstaller { UpdateInstaller(bundleURL: installed, bundleIdentifier: "com.example.demo") }
    private var imageURL: String { source.pages + "download/v1.3.0/" + ReleaseSource.imageName }

    init() throws {
        let id = UUID().uuidString
        folder = FileManager.default.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("ql-update-\(id)")
        source = ReleaseSource(api: "https://releases.test/\(id)/latest", pages: "https://releases.test/\(id)/releases/")
        try Self.makeApp(at: installed, version: "1.2.7")
    }

    func remove() { try? FileManager.default.removeItem(at: folder) }

    static func makeApp(
        at url: URL, version: String, identifier: String = "com.example.demo", system: String = "14.0", signed: Bool = true
    ) throws {
        let files = FileManager.default
        let programs = url.appendingPathComponent("Contents/MacOS")
        try files.createDirectory(at: programs, withIntermediateDirectories: true)
        try files.copyItem(at: URL(fileURLWithPath: "/bin/sleep"), to: programs.appendingPathComponent("Quantloadly"))
        let info = [
            "CFBundleIdentifier": identifier, "CFBundleExecutable": "Quantloadly", "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": version, "LSMinimumSystemVersion": system
        ]
        try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
            .write(to: url.appendingPathComponent("Contents/Info.plist"))
        if signed { try run("/usr/bin/codesign", "--force", "--sign", "-", url.path) }
    }

    static func run(_ tool: String, _ arguments: String...) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
        try #require(process.terminationStatus == 0, "\(tool)")
    }

    func makeImage(version: String = "1.3.0") throws -> Data {
        let content = folder.appendingPathComponent("content-\(UUID().uuidString)")
        try Self.makeApp(at: content.appendingPathComponent("Quantloadly.app"), version: version)
        let image = folder.appendingPathComponent("\(UUID().uuidString).dmg")
        try Self.run("/usr/bin/hdiutil", "create", "-quiet", "-volname", "Demo", "-srcfolder", content.path, image.path)
        return try Data(contentsOf: image)
    }

    func releaseJSON(
        tag: String = "v1.3.0", size: Int = 10, digest: String? = "sha256:" + String(repeating: "a", count: 64),
        image: String? = nil, page: String? = nil, name: String = ReleaseSource.imageName, prerelease: Bool = false
    ) -> Data {
        let asset: [String: Any] = [
            "name": name, "size": size, "digest": digest ?? NSNull(), "browser_download_url": image ?? imageURL
        ]
        let release: [String: Any] = [
            "tag_name": tag, "html_url": page ?? source.pages + "tag/" + tag, "draft": false, "prerelease": prerelease,
            "assets": [asset]
        ]
        return (try? JSONSerialization.data(withJSONObject: release)) ?? Data()
    }

    func publish(_ image: Data, tag: String = "v1.3.0", digest: String? = nil) {
        let sum = SHA256.hash(data: image).map { String(format: "%02x", $0) }.joined()
        StubServer.set(source.api, .init(body: releaseJSON(tag: tag, size: image.count, digest: digest ?? "sha256:" + sum)))
        StubServer.set(imageURL, .init(body: image))
    }

    @MainActor
    func model(installed version: String? = "1.2.7") -> UpdateModel {
        UpdateModel(installedVersion: version, source: source, session: StubServer.session(), installer: installer)
    }

    func installedVersion() throws -> String? {
        let data = try Data(contentsOf: installed.appendingPathComponent("Contents/Info.plist"))
        return (try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])?[
            "CFBundleShortVersionString"
        ] as? String
    }
}

@Suite("Updates from GitHub Releases")
struct UpdateTests {
    @Test
    func versionsCompareByNumber() throws {
        func version(_ text: String) throws -> AppVersion { try #require(AppVersion(text)) }
        #expect(try version("1.2.9") < version("v1.2.10"))
        #expect(try version("1.9.9") < version("2.0"))
        #expect(try version("1.2") == version("1.2.0"))
        #expect(try version("v1.2.7").description == "1.2.7")
        for text in ["", "v", "1.3.0-beta", "1..2", "-1.2", "1.+2", "latest", "99999999999999999999"] {
            #expect(AppVersion(text) == nil, "\(text)")
        }
    }

    @Test
    func theScriptPublishesTheImageTheAppLooksFor() throws {
        let script = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../scripts/release.sh")
        #expect(try String(contentsOf: script, encoding: .utf8).contains("/" + ReleaseSource.imageName))
    }

    @Test
    func onlyCompleteReleasesOfTheProjectAreAccepted() throws {
        let world = try World()
        defer { world.remove() }
        let release = try world.source.release(from: world.releaseJSON())
        #expect(release.version.description == "1.3.0")
        #expect(release.size == 10)
        let elsewhere = "https://example.com/" + ReleaseSource.imageName
        for json in [
            Data("{}".utf8), world.releaseJSON(tag: "nightly"), world.releaseJSON(prerelease: true),
            world.releaseJSON(digest: nil), world.releaseJSON(digest: "sha256:abc"), world.releaseJSON(digest: "md5:0"),
            world.releaseJSON(size: 0), world.releaseJSON(size: 1 << 40), world.releaseJSON(name: "Other.dmg"),
            world.releaseJSON(image: elsewhere), world.releaseJSON(page: "https://example.com"),
            world.releaseJSON(image: world.source.pages + "../../../other/file.dmg"),
        ] {
            #expect(throws: UpdateError.unexpectedRelease) { try world.source.release(from: json) }
        }
        #expect(ReleaseSource.github.api.hasPrefix("https://api.github.com/repos/harlequinml/quantloadly/"))
        #expect(ReleaseSource.github.pages.hasPrefix("https://github.com/harlequinml/quantloadly/"))
    }

    @Test @MainActor
    func aLaunchChecksOnceAndOffersOnlyNewerVersions() async throws {
        let world = try World()
        defer { world.remove() }
        StubServer.set(world.source.api, .init(body: world.releaseJSON()))
        let older = world.model()
        #expect(await older.checkAtLaunch())
        #expect(await !older.checkAtLaunch())
        let requests = StubServer.requests(to: world.source.api)
        #expect(requests.count == 1)
        #expect(requests.first?.value(forHTTPHeaderField: "User-Agent") == "Quantloadly")

        for version in ["1.3.0", "1.4.0"] {
            let current = world.model(installed: version)
            #expect(await !current.checkAtLaunch())
            #expect(current.state == .upToDate)
        }
        // A development build has no version to compare.
        let development = world.model(installed: nil)
        #expect(await !development.checkAtLaunch())
        #expect(development.state == .idle)
        #expect(StubServer.requests(to: world.source.api).count == 3)
    }

    @Test @MainActor
    func onlyAManualCheckShowsItsFailure() async throws {
        let world = try World()
        defer { world.remove() }
        let model = world.model()
        #expect(await !model.checkAtLaunch())
        #expect(model.state == .idle)
        for (status, error) in [(403, UpdateError.rateLimited), (429, .rateLimited), (500, .unavailable(500))] {
            StubServer.set(world.source.api, .init(status: status))
            await model.check()
            #expect(model.state == .failed(error.localizedDescription, release: nil))
        }
    }

    @Test @MainActor
    func anUpdateReplacesTheAppAndQuits() async throws {
        let world = try World()
        defer { world.remove() }
        world.publish(try world.makeImage())
        let model = world.model()
        await model.check()
        guard case .available(let release) = model.state else { Issue.record("\(model.state)"); return }

        // A running job is never interrupted.
        model.isJobRunning = { true }
        model.install(release)
        #expect(model.state == .failed(UpdateError.jobRunning.localizedDescription, release: release))
        #expect(try world.installedVersion() == "1.2.7")

        model.isJobRunning = { false }
        var quits = 0
        model.relaunch = { _, folder in try? FileManager.default.removeItem(at: folder) }
        model.quit = { quits += 1 }
        model.install(release)
        await model.waitForInstallation()
        #expect(quits == 1)
        #expect(try world.installedVersion() == "1.3.0")
        try world.installer.check(world.installed, version: release.version)
    }

    @Test @MainActor
    func aFailedUpdateLeavesTheInstalledAppAlone() async throws {
        let world = try World()
        defer { world.remove() }
        let model = world.model()
        model.quit = { Issue.record("the app must keep running") }
        func install() async throws {
            await model.check()
            guard case .available(let release) = model.state else { Issue.record("\(model.state)"); return }
            model.install(release)
            await model.waitForInstallation()
            #expect(try world.installedVersion() == "1.2.7")
        }
        func failure() -> String? {
            if case .failed(let message, _) = model.state { message } else { nil }
        }
        let image = try world.makeImage()
        world.publish(image, digest: "sha256:" + String(repeating: "0", count: 64))
        try await install()
        #expect(failure() == UpdateError.damagedDownload.localizedDescription)

        // The image holds another version than the release promises.
        world.publish(try world.makeImage(version: "1.2.8"))
        try await install()
        #expect(failure() == UpdateError.invalidApp.localizedDescription)

        world.publish(Data("not an image".utf8))
        try await install()
        #expect(failure() == UpdateError.invalidApp.localizedDescription)

        // The app cannot write to its folder, so Finder takes over.
        world.publish(image)
        let applications = world.installed.deletingLastPathComponent()
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: applications.path)
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: applications.path) }
        var opened: URL?
        model.openFile = { opened = $0 }
        try await install()
        guard case .openedInstaller = model.state else { Issue.record("\(model.state)"); return }
        let file = try #require(opened)
        #expect(file.lastPathComponent == "Quantloadly-1.3.0.dmg")
        #expect(try Data(contentsOf: file) == image)
        try FileManager.default.removeItem(at: file.deletingLastPathComponent())
    }

    @Test
    func foreignDamagedAndTooNewAppsAreRefused() throws {
        let world = try World()
        defer { world.remove() }
        let version = try #require(AppVersion("1.3.0"))
        func check(_ identifier: String = "com.example.demo", system: String = "14.0", signed: Bool = true,
                   damage: Bool = false) throws {
            let app = world.folder.appendingPathComponent("\(UUID().uuidString).app")
            try World.makeApp(at: app, version: "1.3.0", identifier: identifier, system: system, signed: signed)
            if damage {
                let info = app.appendingPathComponent("Contents/Info.plist")
                try (try Data(contentsOf: info) + Data("\n".utf8)).write(to: info)
            }
            try world.installer.check(
                app, version: version, system: .init(majorVersion: 15, minorVersion: 2, patchVersion: 0)
            )
        }
        try check()
        try check(system: "15.2")
        #expect(throws: UpdateError.invalidApp) { try check("com.example.other") }
        #expect(throws: UpdateError.invalidApp) { try check(damage: true) }
        #expect(throws: UpdateError.needsNewerSystem("16.0")) { try check(system: "16.0") }
    }

    @Test
    func copiesThatCannotReplaceThemselvesAreRecognized() throws {
        let world = try World()
        defer { world.remove() }
        #expect(world.installer.canReplaceApp)
        let translocated = world.folder.appendingPathComponent("AppTranslocation/d/Quantloadly.app")
        try World.makeApp(at: translocated, version: "1.2.7", signed: false)
        #expect(!UpdateInstaller(bundleURL: translocated, bundleIdentifier: "com.example.demo").canReplaceApp)
        // Owned by root, like an app from the installer package.
        #expect(!UpdateInstaller(bundleURL: URL(fileURLWithPath: "/System/Applications/Calculator.app"),
                                 bundleIdentifier: "com.apple.calculator").canReplaceApp)
    }
}
