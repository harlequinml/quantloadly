import AppKit
import SwiftUI

@MainActor
private enum DaemonLauncher {
    static let daemonBundleId = "com.quantloadly.app.daemon"

    static var daemonBundleURL: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/QuantloadlyDaemon.app")
    }

    static func ensureDaemonRunning() {
        let url = daemonBundleURL
        guard FileManager.default.fileExists(atPath: url.path) else { return }
        let targetPath = url.standardizedFileURL.path
        let running = NSRunningApplication.runningApplications(withBundleIdentifier: daemonBundleId)
        var alreadyRunningCurrent = false
        for app in running {
            if app.bundleURL?.standardizedFileURL.path == targetPath {
                alreadyRunningCurrent = true
            } else {
                app.terminate()
            }
        }
        guard !alreadyRunningCurrent else { return }
        let cfg = NSWorkspace.OpenConfiguration()
        cfg.activates = false
        cfg.createsNewApplicationInstance = false
        NSWorkspace.shared.openApplication(at: url, configuration: cfg)
    }

    static func ensureDaemonRunningSync() {
        let url = daemonBundleURL
        guard FileManager.default.fileExists(atPath: url.path) else { return }
        let targetPath = url.standardizedFileURL.path
        let running = NSRunningApplication.runningApplications(withBundleIdentifier: daemonBundleId)
        if running.contains(where: { $0.bundleURL?.standardizedFileURL.path == targetPath }) {
            return
        }
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        proc.arguments = ["-g", "-a", url.path]
        let finished = DispatchSemaphore(value: 0)
        proc.terminationHandler = { _ in finished.signal() }
        do {
            try proc.run()
        } catch {
            NSLog("Unable to launch the Quantloadly helper.")
            return
        }
        if finished.wait(timeout: .now() + 2) == .timedOut {
            proc.terminate()
            NSLog("Quantloadly helper launch did not finish within the shutdown deadline.")
        }
    }
}

@MainActor
final class QuantloadlyAppDelegate: NSObject, NSApplicationDelegate {
    var onWillTerminate: (() -> Void)?
    var autoRefreshEnabledProvider: (() -> Bool)?
    var shouldConfirmQuit: (() -> Bool)?
    var shouldKeepRunning: (() -> Bool)?
    var reopenMainWindow: (() -> Void)?

    func applicationDidFinishLaunching(_ notification: Notification) {
        DaemonLauncher.ensureDaemonRunning()
        scheduleBackgroundAgentRegistration()
    }

    /// Best-effort, non-blocking login item registration. The main scene wires the
    /// settings provider right after launch, so wait briefly for it before deciding.
    private func scheduleBackgroundAgentRegistration() {
        Task { @MainActor [weak self] in
            var waitedRounds = 0
            while self?.autoRefreshEnabledProvider == nil, waitedRounds < 20 {
                try? await Task.sleep(for: .milliseconds(50))
                waitedRounds += 1
            }
            let autoRefreshEnabled = self?.autoRefreshEnabledProvider?() ?? true
            Task.detached(priority: .utility) {
                LaunchAgentManager.ensureRegisteredIfNeeded(autoRefreshEnabled: autoRefreshEnabled)
            }
        }
    }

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
        confirmation.messageText = "Keep the current job running?"
        confirmation.informativeText = "Quitting stops the local daemon. "
            + "Quantloadly will check the job status the next time it opens."
        confirmation.addButton(withTitle: "Keep Running")
        confirmation.addButton(withTitle: "Quit")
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
        DaemonLauncher.ensureDaemonRunningSync()
    }

}

@main
struct QuantloadlyApp: App {
    @NSApplicationDelegateAdaptor(QuantloadlyAppDelegate.self) private var appDelegate
    @Environment(\.openWindow) private var openWindow
    @State private var vm = AppViewModel()

    var body: some Scene {
        Window("Quantloadly", id: "main") {
            MainView(vm: vm)
                .onAppear {
                    appDelegate.onWillTerminate = { [vm] in
                        vm.shutdown()
                    }
                    appDelegate.autoRefreshEnabledProvider = { [vm] in
                        vm.settings.autoRefreshEnabled
                    }
                    appDelegate.shouldConfirmQuit = { [vm] in vm.shouldConfirmQuit }
                    appDelegate.shouldKeepRunning = { [vm] in vm.isJobBusy }
                    appDelegate.reopenMainWindow = { openWindow(id: "main") }
                }
        }
        .defaultSize(width: 880, height: 620)

        Settings {
            SettingsView(vm: vm)
        }
    }

}
