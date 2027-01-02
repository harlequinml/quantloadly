import Foundation

/// A released version such as `1.2.7` or `v1.2.7`. Previews such as `1.3.0-beta` have none.
struct AppVersion: Comparable, CustomStringConvertible, Sendable {
    let parts: [Int]

    init?(_ text: String) {
        let numbers = (text.hasPrefix("v") ? text.dropFirst() : text[...])
            .split(separator: ".", omittingEmptySubsequences: false)
        let parts = numbers.compactMap { part in
            part.allSatisfy { $0.isASCII && $0.isNumber } ? Int(part) : nil
        }
        guard !parts.isEmpty, parts.count == numbers.count else { return nil }
        self.parts = parts
    }

    var description: String { parts.map(String.init).joined(separator: ".") }

    static func == (left: Self, right: Self) -> Bool { !(left < right) && !(right < left) }

    static func < (left: Self, right: Self) -> Bool {
        for index in 0..<max(left.parts.count, right.parts.count) {
            let (old, new) = (left.part(index), right.part(index))
            if old != new { return old < new }
        }
        return false
    }

    private func part(_ index: Int) -> Int { index < parts.count ? parts[index] : 0 }
}

/// A published release and its disk image.
struct AppRelease: Equatable, Sendable {
    let version: AppVersion
    let page: URL
    let image: URL
    let size: Int64
    let sha256: String
}

enum UpdateError: LocalizedError, Equatable {
    case rateLimited
    case unavailable(Int)
    case unexpectedRelease
    case damagedDownload
    case invalidApp
    case needsNewerSystem(String)
    case jobRunning
    /// The app cannot replace itself where it is installed.
    case notReplaceable

    var errorDescription: String? {
        switch self {
        case .rateLimited:
            String(localized: "GitHub accepts no more requests from this network for now. Try again in an hour.")
        case .unavailable(let status):
            String(localized: "GitHub returned an error (HTTP \(status)). Try again later.")
        case .unexpectedRelease:
            String(localized: "The latest release on GitHub has no installer that the app can check.")
        case .damagedDownload:
            String(localized: "The downloaded file does not match the release on GitHub. Try again.")
        case .invalidApp:
            String(localized: "The downloaded app did not pass the check. Nothing was changed.")
        case .needsNewerSystem(let version):
            String(localized: "The new version needs macOS \(version) or later.")
        case .jobRunning:
            String(localized: "Wait until the current job is finished, then update.")
        case .notReplaceable:
            String(localized: "The app cannot replace itself in this folder.")
        }
    }
}

private struct GitHubRelease: Decodable {
    let tag: String; let page: String; let draft: Bool; let prerelease: Bool; let assets: [GitHubAsset]
    enum CodingKeys: String, CodingKey { case draft, prerelease, assets; case tag = "tag_name"; case page = "html_url" }
}

private struct GitHubAsset: Decodable {
    let name: String; let size: Int64; let digest: String?; let url: String
    enum CodingKeys: String, CodingKey { case name, size, digest; case url = "browser_download_url" }
}

/// Where releases are published.
struct ReleaseSource: Sendable {
    static let github = ReleaseSource(
        api: "https://api.github.com/repos/harlequinml/quantloadly/releases/latest",
        pages: "https://github.com/harlequinml/quantloadly/releases/"
    )
    /// The name that `scripts/release.sh` gives the disk image.
    static let imageName = "Quantloadly-arm64.dmg"
    private static let largestImage: Int64 = 500 * 1024 * 1024

    let api: String
    let pages: String

    func latest(session: URLSession) async throws -> AppRelease {
        guard let url = URL(string: api) else { throw UpdateError.unexpectedRelease }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        // GitHub requires a name. The default one would also tell the macOS version.
        request.setValue("Quantloadly", forHTTPHeaderField: "User-Agent")
        let (data, response) = try await session.data(for: request)
        switch (response as? HTTPURLResponse)?.statusCode ?? 0 {
        case 200: return try release(from: data)
        case 403, 429: throw UpdateError.rateLimited
        case let status: throw UpdateError.unavailable(status)
        }
    }

    func release(from data: Data) throws -> AppRelease {
        guard let answer = try? JSONDecoder().decode(GitHubRelease.self, from: data),
              !answer.draft, !answer.prerelease,
              let version = AppVersion(answer.tag),
              let page = trusted(answer.page),
              let asset = answer.assets.first(where: { $0.name == Self.imageName }),
              (1...Self.largestImage).contains(asset.size),
              let image = trusted(asset.url),
              let digest = asset.digest?.lowercased(), digest.hasPrefix("sha256:") else {
            throw UpdateError.unexpectedRelease
        }
        let sha256 = String(digest.dropFirst("sha256:".count))
        guard sha256.count == 64, sha256.allSatisfy(\.isHexDigit) else { throw UpdateError.unexpectedRelease }
        return AppRelease(version: version, page: page, image: image, size: asset.size, sha256: sha256)
    }

    /// Only addresses of this project's releases are opened or downloaded.
    private func trusted(_ text: String) -> URL? {
        guard let url = URL(string: text)?.standardized, url.absoluteString.hasPrefix(pages) else { return nil }
        return url
    }
}
