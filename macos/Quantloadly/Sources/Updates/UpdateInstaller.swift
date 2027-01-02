import CryptoKit
import Darwin
import Foundation
import Security

/// Downloads a release, checks it and puts it in place of the installed app.
struct UpdateInstaller: Sendable {
    let bundleURL: URL
    let bundleIdentifier: String

    private static let appName = "Quantloadly.app"

    /// The checked app, still beside the installed one.
    struct Prepared: Sendable {
        let app: URL
        /// Temporary folder that holds `app` and, after the replacement, the previous version.
        let folder: URL
    }

    /// Whether the app may replace its own bundle. It may not when it runs from the disk image
    /// or from a copy made by Gatekeeper, and when the installer package made root its owner.
    var canReplaceApp: Bool {
        let files = FileManager.default
        let owner = (try? files.attributesOfItem(atPath: bundleURL.path))?[.ownerAccountID] as? NSNumber
        return !bundleURL.path.contains("/AppTranslocation/")
            && owner?.uint32Value == getuid()
            && files.isWritableFile(atPath: bundleURL.path)
            && files.isWritableFile(atPath: bundleURL.deletingLastPathComponent().path)
    }

    /// Returns a disk image whose size and checksum match the release.
    static func download(
        _ release: AppRelease, session: URLSession, progress: @escaping @Sendable (Double) -> Void
    ) async throws -> URL {
        var request = URLRequest(url: release.image, timeoutInterval: 60)
        request.setValue("Quantloadly", forHTTPHeaderField: "User-Agent")
        let observer = DownloadProgress(report: progress)
        let (file, response) = try await session.download(for: request, delegate: observer)
        defer { try? FileManager.default.removeItem(at: file) }
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard status == 200 else { throw UpdateError.unavailable(status) }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("Quantloadly-Update-\(UUID().uuidString)")
        try FileManager.default.createDirectory(
            at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700]
        )
        do {
            let image = folder.appendingPathComponent("Quantloadly-\(release.version).dmg")
            try FileManager.default.moveItem(at: file, to: image)
            guard try matches(image, release) else { throw UpdateError.damagedDownload }
            return image
        } catch {
            try? FileManager.default.removeItem(at: folder)
            throw error
        }
    }

    static func matches(_ file: URL, _ release: AppRelease) throws -> Bool {
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        var hash = SHA256()
        var size: Int64 = 0
        while let chunk = try handle.read(upToCount: 1 << 20), !chunk.isEmpty {
            hash.update(data: chunk)
            size += Int64(chunk.count)
        }
        return size == release.size
            && hash.finalize().map { String(format: "%02x", $0) }.joined() == release.sha256
    }

    /// Copies the app out of the disk image and checks the copy.
    func prepare(_ image: URL, version: AppVersion) throws -> Prepared {
        let files = FileManager.default
        // A folder on the volume of the installed app, so that both can be exchanged.
        let folder = try files.url(
            for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: bundleURL, create: true
        )
        do {
            let app = folder.appendingPathComponent(Self.appName)
            let mountPoint = folder.appendingPathComponent("image")
            try files.createDirectory(at: mountPoint, withIntermediateDirectories: false)
            try Self.run("/usr/bin/hdiutil", [
                "attach", "-quiet", "-nobrowse", "-noautoopen", "-readonly", "-mountpoint", mountPoint.path, image.path
            ])
            do {
                defer { Self.detach(mountPoint) }
                try files.copyItem(at: mountPoint.appendingPathComponent(Self.appName), to: app)
            }
            try check(app, version: version)
            return Prepared(app: app, folder: folder)
        } catch {
            try? files.removeItem(at: folder)
            throw error
        }
    }

    func check(_ app: URL, version: AppVersion, system: OperatingSystemVersion? = nil) throws {
        let values = try app.resourceValues(forKeys: [.isSymbolicLinkKey, .isDirectoryKey])
        guard values.isDirectory == true, values.isSymbolicLink != true,
              let data = try? Data(contentsOf: app.appendingPathComponent("Contents/Info.plist")),
              let info = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
              info["CFBundleIdentifier"] as? String == bundleIdentifier,
              (info["CFBundleShortVersionString"] as? String).flatMap(AppVersion.init) == version,
              Self.hasValidSignature(app) else { throw UpdateError.invalidApp }
        let current = system ?? ProcessInfo.processInfo.operatingSystemVersion
        if let minimum = info["LSMinimumSystemVersion"] as? String, let needed = AppVersion(minimum),
           let running = AppVersion("\(current.majorVersion).\(current.minorVersion).\(current.patchVersion)"),
           running < needed {
            throw UpdateError.needsNewerSystem(minimum)
        }
    }

    /// The signature is ad-hoc: it shows that the app is complete, not who made it.
    /// The origin rests on HTTPS and the checksum published by GitHub.
    private static func hasValidSignature(_ app: URL) -> Bool {
        var code: SecStaticCode?
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code else { return false }
        let flags = SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate)
        return SecStaticCodeCheckValidity(code, flags, nil) == errSecSuccess
    }

    /// Exchanges the two apps in one step, so an interruption leaves a complete app in place.
    func replace(with prepared: Prepared) throws {
        guard renamex_np(prepared.app.path, bundleURL.path, UInt32(RENAME_SWAP)) == 0 else {
            throw UpdateError.notReplaceable
        }
    }

    /// Waits for this process to end, removes the previous version and opens the new one.
    func relaunchAfterExit(removing folder: URL) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", """
        tries=0
        while kill -0 "$1" 2>/dev/null; do
          tries=$((tries + 1))
          [ "$tries" -lt 600 ] || exit 0
          sleep 0.1
        done
        rm -rf "$3"
        exec /usr/bin/open "$2"
        """, "quantloadly-relaunch", "\(getpid())", bundleURL.path, folder.path]
        try process.run()
    }

    private static func detach(_ mountPoint: URL) {
        if (try? run("/usr/bin/hdiutil", ["detach", "-quiet", mountPoint.path])) == nil {
            try? run("/usr/bin/hdiutil", ["detach", "-quiet", "-force", mountPoint.path])
        }
    }

    private static func run(_ tool: String, _ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = arguments
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw UpdateError.invalidApp }
    }
}

private final class DownloadProgress: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    private let report: @Sendable (Double) -> Void
    /// Set once, before the task starts.
    private var observation: NSKeyValueObservation?

    init(report: @escaping @Sendable (Double) -> Void) { self.report = report }

    func urlSession(_ session: URLSession, didCreateTask task: URLSessionTask) {
        observation = task.progress.observe(\.fractionCompleted) { [report] progress, _ in
            report(progress.fractionCompleted)
        }
    }
}
