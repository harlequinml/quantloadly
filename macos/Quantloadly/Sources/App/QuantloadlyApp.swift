import AppKit
import SwiftUI

@MainActor
enum DaemonLauncher {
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
