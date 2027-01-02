import AppKit
import Foundation
import Observation

/// Looks for a newer release and installs it when the user agrees.
@MainActor
@Observable
final class UpdateModel {
    enum State: Equatable {
        case idle
        case checking
        case upToDate
        case available(AppRelease)
        case downloading(AppRelease, Double)
        case installing(AppRelease)
        /// The checked disk image is open in Finder, because the app could not replace itself.
        case openedInstaller(AppRelease)
        /// `release` is `nil` when the check itself failed.
        case failed(String, release: AppRelease?)
    }

    private(set) var state: State = .idle
    let installedVersion: AppVersion?
    @ObservationIgnored var isJobRunning: () -> Bool = { false }
    @ObservationIgnored var openFile: (URL) -> Void = { NSWorkspace.shared.open($0) }
    @ObservationIgnored var relaunch: (UpdateInstaller, URL) -> Void = { installer, folder in
        try? installer.relaunchAfterExit(removing: folder)
    }
    @ObservationIgnored var quit: () -> Void = {
        // An open sheet would otherwise keep the app running.
        for window in NSApp.windows { window.attachedSheet?.preventsApplicationTerminationWhenModal = false }
        NSApp.terminate(nil)
    }

    private let source: ReleaseSource
    private let session: URLSession
    private let installer: UpdateInstaller
    private var checkedAtLaunch = false
    private var installation: Task<Void, Never>?

    init(
        installedVersion: String? = AppViewModel.bundleVersion,
        source: ReleaseSource = .github,
        session: URLSession = URLSession(configuration: .ephemeral),
        installer: UpdateInstaller = UpdateInstaller(
            bundleURL: Bundle.main.bundleURL, bundleIdentifier: "com.quantloadly.app"
        )
    ) {
        self.installedVersion = installedVersion.flatMap(AppVersion.init)
        self.source = source
        self.session = session
        self.installer = installer
    }

    var isWorking: Bool {
        switch state {
        case .checking, .downloading, .installing: true
        default: false
        }
    }

    /// Checks once per launch and returns whether there is something to offer.
    /// A failed check stays silent: the user did not ask for it.
    func checkAtLaunch() async -> Bool {
        guard !checkedAtLaunch, installedVersion != nil else { return false }
        checkedAtLaunch = true
        guard state == .idle else { return false }
        await check()
        switch state {
        case .available: return true
        case .failed: state = .idle
        default: break
        }
        return false
    }

    func check() async {
        guard !isWorking else { return }
        guard let installedVersion else {
            state = .failed(String(localized: "Only the installed app can look for updates."), release: nil)
            return
        }
        state = .checking
        do {
            let release = try await source.latest(session: session)
            state = installedVersion < release.version ? .available(release) : .upToDate
        } catch {
            state = .failed(error.localizedDescription, release: nil)
        }
    }

    func install(_ release: AppRelease) {
        guard !isWorking else { return }
        guard !isJobRunning() else {
            state = .failed(UpdateError.jobRunning.localizedDescription, release: release)
            return
        }
        state = .downloading(release, 0)
        installation = Task {
            do {
                try await downloadAndInstall(release)
            } catch {
                state = Task.isCancelled
                    ? .available(release)
                    : .failed(error.localizedDescription, release: release)
            }
        }
    }

    func cancelDownload() {
        guard case .downloading = state else { return }
        installation?.cancel()
    }

    func waitForInstallation() async { await installation?.value }

    private func downloadAndInstall(_ release: AppRelease) async throws {
        let image = try await UpdateInstaller.download(release, session: session) { [weak self] fraction in
            Task { @MainActor in self?.showProgress(fraction, of: release) }
        }
        do {
            try Task.checkCancellation()
            state = .installing(release)
            guard installer.canReplaceApp else { return openInstaller(image, release) }
            let prepared = try await Task.detached { [installer] in
                try installer.prepare(image, version: release.version)
            }.value
            do {
                // Another job may have started during the download.
                guard !isJobRunning() else { throw UpdateError.jobRunning }
                try installer.replace(with: prepared)
            } catch {
                try? FileManager.default.removeItem(at: prepared.folder)
                // macOS can refuse the change although the folder is writable.
                if error as? UpdateError == .notReplaceable { return openInstaller(image, release) }
                throw error
            }
            removeDownload(image)
            relaunch(installer, prepared.folder)
            quit()
        } catch {
            removeDownload(image)
            throw error
        }
    }

    private func showProgress(_ fraction: Double, of release: AppRelease) {
        guard case .downloading(release, _) = state else { return }
        state = .downloading(release, fraction)
    }

    private func openInstaller(_ image: URL, _ release: AppRelease) {
        openFile(image)
        state = .openedInstaller(release)
    }

    private func removeDownload(_ image: URL) {
        try? FileManager.default.removeItem(at: image.deletingLastPathComponent())
    }
}
