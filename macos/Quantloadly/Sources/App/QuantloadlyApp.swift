import AppKit
import SwiftUI

@MainActor
enum DaemonLauncher {
    static let daemonBundleId = "com.quantloadly.app.daemon"
    private static var relaunchTask: Task<Void, Never>?

    static var daemonBundleURL: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/QuantloadlyDaemon.app")
    }

    static func ensureDaemonRunning() {
        let url = daemonBundleURL
        guard FileManager.default.fileExists(atPath: url.path) else { return }
        let targetPath = url.standardizedFileURL.path
        let running = NSRunningApplication.runningApplications(withBundleIdentifier: daemonBundleId)
        let executable = url.appendingPathComponent("Contents/MacOS/QuantloadlyDaemon")
        var alreadyRunningCurrent = false
        var obsolete: [NSRunningApplication] = []
        var replaced: [NSRunningApplication] = []
        for app in running {
            if app.bundleURL?.standardizedFileURL.path == targetPath, !app.isTerminated {
                if isOutdated(app, executable: executable) {
                    replaced.append(app)
                } else {
                    alreadyRunningCurrent = true
                }
            } else if !app.isTerminated {
                app.terminate()
                obsolete.append(app)
            }
        }
        guard !alreadyRunningCurrent else { return }
        relaunchTask?.cancel()
        relaunchTask = Task { await relaunch(url, obsolete: obsolete, replaced: replaced) }
    }

    private static func relaunch(_ url: URL, obsolete: [NSRunningApplication], replaced: [NSRunningApplication]) async {
        // Stopping the helper also stops a refresh it started. Let it finish first.
        while replaced.contains(where: { !$0.isTerminated && RunningExecutable.hasChildren(pid: $0.processIdentifier) }) {
            try? await Task.sleep(for: .seconds(2))
            guard !Task.isCancelled else { return }
        }
        for app in replaced where !app.isTerminated { app.terminate() }
        await waitForTermination(obsolete + replaced)
        guard !Task.isCancelled else { return }
        await Task.detached(priority: .utility) { LaunchAgentManager.renewAfterUpdate(.helper) }.value
        guard !Task.isCancelled else { return }
        let cfg = NSWorkspace.OpenConfiguration()
        cfg.activates = false
        cfg.createsNewApplicationInstance = false
        _ = try? await NSWorkspace.shared.openApplication(at: url, configuration: cfg)
    }

    /// Whether the helper runs the program or the launchd settings of another version.
    private static func isOutdated(_ helper: NSRunningApplication, executable: URL) -> Bool {
        LaunchAgentManager.needsRenewal(.helper)
            || RunningExecutable.isReplaced(pid: helper.processIdentifier, executable: executable)
    }

    static func stop() {
        relaunchTask?.cancel()
        for app in running { app.terminate() }
    }

    private static func waitForTermination(_ obsolete: [NSRunningApplication]) async {
        for _ in 0..<20 {
            if Task.isCancelled || obsolete.allSatisfy(\.isTerminated) { return }
            try? await Task.sleep(for: .milliseconds(75))
        }
        for app in obsolete where !app.isTerminated {
            _ = app.forceTerminate()
        }
    }

    static var running: [NSRunningApplication] {
        NSRunningApplication.runningApplications(withBundleIdentifier: daemonBundleId)
    }

    static func startForAutoRefresh() {
        ensureDaemonRunning()
        Task.detached(priority: .utility) {
            LaunchAgentManager.ensureRegisteredIfNeeded(autoRefreshEnabled: true)
        }
    }

}

@MainActor
final class QuantloadlyAppDelegate: NSObject, NSApplicationDelegate {
    var onWillTerminate: (() -> Void)?
    var shouldConfirmQuit: (() -> Bool)?
    var shouldKeepRunning: (() -> Bool)?
    var reopenMainWindow: (() -> Void)?

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        shouldKeepRunning?() != true
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        guard !hasVisibleWindows, let reopenMainWindow else { return true }
        reopenMainWindow()
        return false
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard shouldConfirmQuit?() == true else { return .terminateNow }
        let confirmation = NSAlert()
        confirmation.messageText = String(localized: "Keep the current job running?")
        confirmation.informativeText = String(
            localized: "Quitting stops the local daemon. Quantloadly will check the job status the next time it opens."
        )
        confirmation.addButton(withTitle: String(localized: "Keep Running"))
        confirmation.addButton(withTitle: String(localized: "Quit"))
        confirmation.buttons.first?.keyEquivalent = "\r"
        guard confirmation.runModal() == .alertSecondButtonReturn else {
            Task { @MainActor in
                if !NSApp.windows.contains(where: { $0.isVisible && $0.canBecomeMain }) {
                    reopenMainWindow?()
                }
            }
            return .terminateCancel
        }
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        onWillTerminate?()
    }

}

@main
struct QuantloadlyApp: App {
    @NSApplicationDelegateAdaptor(QuantloadlyAppDelegate.self) private var appDelegate
    @Environment(\.openWindow) private var openWindow
    @State private var vm = AppViewModel()
    @State private var updates = UpdateModel()
    @State private var permissions = PermissionsModel()

    var body: some Scene {
        Window("Quantloadly", id: "main") {
            MainView(vm: vm)
                .environment(updates)
                .environment(permissions)
                .task {
                    permissions.start()
                    updates.isJobRunning = { [vm] in vm.isUpdateUnsafe }
                    if await updates.checkAtLaunch() {
                        openWindow(id: UpdateView.windowID)
                    } else {
                        permissions.allowFirstPrompt()
                    }
                }
                .onAppear {
                    appDelegate.onWillTerminate = { [vm] in
                        vm.shutdown()
                    }
                    appDelegate.shouldConfirmQuit = { [vm] in vm.shouldConfirmQuit }
                    appDelegate.shouldKeepRunning = { [vm] in vm.isJobBusy }
                    appDelegate.reopenMainWindow = { openWindow(id: "main") }
                }
        }
        .defaultSize(width: 960, height: 680)
        .commands {
            WorkspaceMenu()
            UpdateMenu(updates: updates)
        }

        Window("Software Update", id: UpdateView.windowID) {
            UpdateView(updates: updates, isJobRunning: vm.isUpdateUnsafe)
        }
        .windowResizability(.contentSize)
        .defaultPosition(.center)
        .commandsRemoved()

        Settings {
            SettingsView(vm: vm)
                .environment(updates)
                .environment(permissions)
        }
    }

}
