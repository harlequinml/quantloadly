import Foundation

private struct BehaviorMismatch: Error {
    let message: String

    init(_ message: String) {
        self.message = message
    }
}

@main
enum ViewModelProbe {
    @MainActor
    static func main() async throws {
        guard let home = ProcessInfo.processInfo.environment["HOME"] else {
            throw BehaviorMismatch("Missing isolated home")
        }
        let directory = URL(fileURLWithPath: home, isDirectory: true)
        let model = AppViewModel()
        defer { model.shutdown() }
        await model.bootstrap()
        guard model.errorBanner == nil, model.settings.refreshIntervalMinutes == 37,
              model.signingMode == .appleIdSideload, model.profileStatus?.profileVersion == 1 else {
            throw BehaviorMismatch("Bootstrap did not load expected settings and profile")
        }

        let slow = directory.appendingPathComponent("slow.ipa")
        let newest = directory.appendingPathComponent("newest.ipa")
        let ready = directory.appendingPathComponent("slow-ready")
        let earlier = Task { await model.inspectIPA(url: slow) }
        let deadline = ContinuousClock.now + .seconds(3)
        while !FileManager.default.fileExists(atPath: ready.path) {
            guard ContinuousClock.now < deadline else {
                earlier.cancel()
                throw BehaviorMismatch("Mock never received the first inspection request")
            }
            try await Task.sleep(for: .milliseconds(10))
        }
        await model.inspectIPA(url: newest)
        await earlier.value
        guard model.selectedIPAPath == newest.path, model.preflight?.bundleId == "com.example.newest",
              model.errorBanner == nil else {
            throw BehaviorMismatch("A late failure displaced the newer IPA")
        }

        await model.inspectIPA(url: directory.appendingPathComponent("invalid.ipa"))
        guard model.preflight == nil, model.errorBanner?.contains("fixture inspection failed") == true else {
            throw BehaviorMismatch("An invalid selection left a usable preflight report")
        }
        await model.startJob()
        guard model.activeJobId == nil else {
            throw BehaviorMismatch("The invalid IPA started an install job")
        }
        await model.inspectIPA(url: newest)
        guard model.preflight?.bundleId == "com.example.newest", model.errorBanner == nil else {
            throw BehaviorMismatch("A new selection did not recover from the previous failure")
        }
    }
}
