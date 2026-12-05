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

    func applicationDidFinishLaunching(_ notification: Notification) {
        DaemonLauncher.ensureDaemonRunning()
        scheduleBackgroundAgentRegistration()
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleWindowWillClose(_:)),
            name: NSWindow.willCloseNotification,
            object: nil
        )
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
        true
    }

    func applicationWillTerminate(_ notification: Notification) {
        onWillTerminate?()
        DaemonLauncher.ensureDaemonRunningSync()
    }

    @objc private func handleWindowWillClose(_ notification: Notification) {
        let closing = notification.object as? NSWindow
        Task { @MainActor in
            let hasVisibleMain = NSApp.windows.contains { win in
                win !== closing
                    && win.isVisible
                    && win.canBecomeMain
                    && win.level == .normal
            }
            if !hasVisibleMain {
                NSApp.terminate(nil)
            }
        }
    }
}

@main
struct QuantloadlyApp: App {
    @NSApplicationDelegateAdaptor(QuantloadlyAppDelegate.self) private var appDelegate
    @State private var vm = AppViewModel()

    var body: some Scene {
        WindowGroup("Quantloadly", id: "main") {
            MainView(vm: vm)
                .onAppear {
                    appDelegate.onWillTerminate = { [vm] in
                        vm.shutdown()
                    }
                    appDelegate.autoRefreshEnabledProvider = { [vm] in
                        vm.settings.autoRefreshEnabled
                    }
                }
        }
        .defaultSize(width: 880, height: 620)

        Settings {
            SettingsView(vm: vm)
        }
    }

}
