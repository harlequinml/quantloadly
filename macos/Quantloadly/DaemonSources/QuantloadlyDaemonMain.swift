import AppKit
import Foundation
import os
import UserNotifications

struct DaemonDeviceDTO: Decodable, Sendable {
    let udid: String; let name: String; let connection: String
}

struct DaemonManagedAppDTO: Decodable, Sendable {
    let id: String; let deviceUdid: String; let appName: String
    let profileExpiresAt: String; let autoRefresh: Bool; let status: String
    let effectiveExpiry: String?
    let inputUnavailable: Bool?; let lastError: String?
    enum CodingKeys: String, CodingKey {
        case id, status; case deviceUdid = "device_udid"; case appName = "app_name"
        case profileExpiresAt = "profile_expires_at"; case autoRefresh = "auto_refresh"
        case effectiveExpiry = "effective_expiry"
        case inputUnavailable = "input_unavailable"; case lastError = "last_error"
    }
}

struct DaemonStatusSnapshot: Decodable, Sendable {
    let autoRefreshEnabled: Bool; let refreshWindowHours: Int
    let dueConnectedCount: Int; let showMenuBarIcon: Bool?
    let privacyMode: Bool?
    let notificationsEnabled: Bool?
    let deviceDiscoveryFailed: Bool?
    let devices: [DaemonDeviceDTO]; let managedApps: [DaemonManagedAppDTO]
    enum CodingKeys: String, CodingKey {
        case devices; case autoRefreshEnabled = "auto_refresh_enabled"
        case refreshWindowHours = "refresh_window_hours"
        case dueConnectedCount = "due_connected_count"; case showMenuBarIcon = "show_menu_bar_icon"
        case managedApps = "managed_apps"
        case privacyMode = "privacy_mode"
        case notificationsEnabled = "notifications_enabled"
        case deviceDiscoveryFailed = "device_discovery_failed"
    }
}

@MainActor
final class DaemonAppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let runner = SubprocessRunner()
    private let logger = Logger(subsystem: "com.quantloadly.app.daemon", category: "Auto-Refresh")
    private var statusItem: NSStatusItem?
    let menu = NSMenu()
    var snapshot: DaemonStatusSnapshot?
    var isRefreshing = false
    var statusFailure: String?
    var refreshFailure: String?
    var lastSummary: String?
    private var checkingNotifications = false
    private var statusRequest = 0
    private var pollTask: Task<Void, Never>?
    private var settingsUpdate: Task<Void, Never>?
    private var wakeWaiter: CheckedContinuation<Void, Never>?
    private var wakePending = false
    private var menuRefreshTask: Task<Void, Never>?

    private var mainAppURL: URL {
        Bundle.main.bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
    }

    private var quantloadlydPath: String {
        mainAppURL.appendingPathComponent("Contents/MacOS/quantloadlyd").path
    }

    /// Other running copies: those from this bundle and those from another location.
    private func otherCopies() -> (same: [NSRunningApplication], elsewhere: [NSRunningApplication]) {
        let myPID = ProcessInfo.processInfo.processIdentifier
        let myPath = Bundle.main.bundleURL.standardizedFileURL.path
        let others = NSRunningApplication
            .runningApplications(withBundleIdentifier: "com.quantloadly.app.daemon")
            .filter { $0.processIdentifier != myPID && !$0.isTerminated }
        return (
            others.filter { $0.bundleURL?.standardizedFileURL.path == myPath },
            others.filter { $0.bundleURL?.standardizedFileURL.path != myPath }
        )
    }

    /// The app and launchd can start the helper at the same moment. The earlier copy stays:
    /// if each one only saw the other and quit, no helper would be left.
    private func yieldsToEarlierCopy() -> Bool {
        let copies = otherCopies().same.map(\.processIdentifier)
        guard ProcessStart.isAnyEarlier(copies, than: getpid()) else { return false }
        NSApp.terminate(nil)
        return true
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard !yieldsToEarlierCopy() else { return }
        for old in otherCopies().elsewhere { old.terminate() }

        DistributedNotificationCenter.default().addObserver(
            self,
            selector: #selector(handleMenuBarIconNotification(_:)),
            name: Notification.Name("com.quantloadly.app.menuBarIconChanged"),
            object: nil
        )
        startPollingLoop()
    }

    func applicationWillTerminate(_ notification: Notification) {
        DistributedNotificationCenter.default().removeObserver(self)
        pollTask?.cancel()
        pollTask = nil
        settingsUpdate?.cancel()
        menuRefreshTask?.cancel()
        menuRefreshTask = nil
        signalWake()
        runner.terminateActiveRefresh()
    }

    @objc func handleMenuBarIconNotification(_ notification: Notification) {
        signalWake()
        guard settingsUpdate == nil else { return }
        settingsUpdate = Task { [weak self] in
            guard let self else { return }
            defer { self.settingsUpdate = nil }
            await self.fetchStatus()
            guard !Task.isCancelled, let visible = self.snapshot?.showMenuBarIcon else { return }
            self.setMenuBarIconVisible(visible)
        }
    }

    private func waitForWake() async {
        if wakePending {
            wakePending = false
            return
        }
        await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                if wakePending {
                    wakePending = false
                    continuation.resume()
                } else {
                    wakeWaiter = continuation
                }
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                self?.signalWake()
            }
        }
    }

    private func signalWake() {
        if let waiter = wakeWaiter {
            wakeWaiter = nil
            wakePending = false
            waiter.resume()
        } else {
            wakePending = true
        }
    }

    private func setMenuBarIconVisible(_ visible: Bool) {
        if visible {
            if statusItem == nil {
                setupStatusItem()
            } else {
                rebuildMenu()
            }
        } else if let item = statusItem {
            NSStatusBar.system.removeStatusItem(item)
            statusItem = nil
        }
    }

    private func setupStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let btn = item.button {
            let img = makeMenuBarTemplateIcon()
            btn.image = img
            btn.toolTip = "Quantloadly Auto-Refresh"
        }
        menu.autoenablesItems = false
        menu.delegate = self
        item.menu = menu
        statusItem = item
        rebuildMenu()
    }

    private func makeMenuBarTemplateIcon() -> NSImage {
        let image = NSImage(size: NSSize(width: 18, height: 18), flipped: true) { _ in
            NSColor.black.setStroke()
            let path = NSBezierPath()
            path.lineWidth = 1.5
            path.lineCapStyle = .round
            path.lineJoinStyle = .round
            let center = CGPoint(x: 9, y: 9)
            let radius: CGFloat = 5.6
            let arrowLen: CGFloat = 2.475

            for (startDeg, endDeg) in [(-152.0, -28.0), (28.0, 152.0)] {
                let sRad = startDeg * .pi / 180
                let eRad = endDeg * .pi / 180
                path.move(to: CGPoint(x: center.x + radius * cos(sRad), y: center.y + radius * sin(sRad)))
                path.appendArc(withCenter: center, radius: radius, startAngle: startDeg, endAngle: endDeg, clockwise: false)
                let tip = CGPoint(x: center.x + radius * cos(eRad), y: center.y + radius * sin(eRad))
                let leg1 = (endDeg + 225) * .pi / 180
                let leg2 = (endDeg - 45) * .pi / 180
                path.move(to: CGPoint(x: tip.x + arrowLen * cos(leg1), y: tip.y + arrowLen * sin(leg1)))
                path.line(to: tip)
                path.line(to: CGPoint(x: tip.x + arrowLen * cos(leg2), y: tip.y + arrowLen * sin(leg2)))
            }
            path.stroke()
            return true
        }
        image.isTemplate = true
        image.accessibilityDescription = "Quantloadly Auto-Refresh"
        return image
    }

    func menuWillOpen(_ menu: NSMenu) {
        rebuildMenu()
        menuRefreshTask?.cancel()
        menuRefreshTask = Task { [weak self] in
            guard let self else { return }
            await self.fetchStatus()
            guard !Task.isCancelled else { return }
            self.setMenuBarIconVisible(self.snapshot?.showMenuBarIcon ?? true)
        }
    }

    private func startPollingLoop() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            guard let self else { return }
            await self.fetchStatus()
            self.setMenuBarIconVisible(self.snapshot?.showMenuBarIcon ?? true)
            while !Task.isCancelled {
                if self.snapshot?.autoRefreshEnabled == false {
                    await self.waitForWake()
                } else {
                    try? await Task.sleep(for: .seconds(300))
                }
                guard !Task.isCancelled else { break }
                guard !self.isRefreshing else { continue }
                // An earlier copy may not have been visible yet when this one launched.
                guard !self.yieldsToEarlierCopy() else { return }
                let statusIsCurrent = await self.fetchStatus()
                self.setMenuBarIconVisible(self.snapshot?.showMenuBarIcon ?? true)
                if statusIsCurrent, let snap = self.snapshot,
                   snap.autoRefreshEnabled,
                   snap.dueConnectedCount > 0 {
                    await self.runRefresh(force: false)
                }
            }
        }
    }

    @discardableResult
    private func fetchStatus() async -> Bool {
        statusRequest += 1
        let request = statusRequest
        let output = await runner.run(
            binaryPath: quantloadlydPath,
            arguments: ["cli", "status", "--json", "--menu"],
            timeout: 20
        )
        guard request == statusRequest, !Task.isCancelled else { return false }
        if output.status == 0, !output.timedOut,
           let decoded = try? JSONDecoder().decode(DaemonStatusSnapshot.self, from: output.stdout) {
            snapshot = decoded
            Task { await self.notifyIfNeeded(decoded) }
            statusFailure = nil
            if decoded.deviceDiscoveryFailed != true,
               decoded.managedApps.allSatisfy({ $0.lastError == nil }) {
                refreshFailure = nil
            }
            return true
        }
        let message = output.timedOut
            ? String(localized: "Status check timed out")
            : String(localized: "Auto-Refresh status unavailable")
        reportFailure(message, output)
        statusFailure = message
        return false
    }

    private func notifyIfNeeded(_ status: DaemonStatusSnapshot) async {
        guard status.notificationsEnabled == true, status.autoRefreshEnabled, !checkingNotifications else { return }
        checkingNotifications = true
        defer { checkingNotifications = false }
        let center = UNUserNotificationCenter.current()
        let defaults = UserDefaults.standard
        for app in status.managedApps where app.autoRefresh {
            let key = "refreshAlert." + app.id
            let expiry = app.effectiveExpiry ?? app.profileExpiresAt
            let needsAction = app.status != "active" || app.inputUnavailable == true || app.lastError != nil
            let deadline = parseDate(expiry)?.timeIntervalSinceNow ?? .infinity
            guard needsAction || deadline < 86_400 else {
                defaults.removeObject(forKey: key)
                continue
            }
            let event = expiry + (needsAction ? ".action." + app.status : ".expiry")
            guard defaults.string(forKey: key) != event else { continue }
            do {
                guard try await center.requestAuthorization(options: [.alert]),
                      snapshot?.notificationsEnabled == true, snapshot?.autoRefreshEnabled == true else { return }
                let content = UNMutableNotificationContent()
                content.title = "Quantloadly"
                content.body = needsAction
                    ? String(localized: "Auto-Refresh needs attention. Open Quantloadly for details.")
                    : String(localized: "An app needs renewal within 24 hours. Connect your device.")
                try await center.add(UNNotificationRequest(identifier: key, content: content, trigger: nil))
                defaults.set(event, forKey: key)
            } catch {
                logger.error("Refresh notification unavailable")
            }
        }
    }

    private func runRefresh(force: Bool) async {
        guard !isRefreshing else { return }
        isRefreshing = true
        defer {
            isRefreshing = false
            rebuildMenu()
        }
        refreshFailure = nil
        rebuildMenu()
        let args = force ? ["refresh", "--force"] : ["refresh"]
        let output = await runner.run(
            binaryPath: quantloadlydPath, arguments: args, timeout: 30 * 60, trackAsRefresh: true
        )
        lastSummary = String(data: output.stdout, encoding: .utf8).flatMap(RefreshSummaryText.localized)
        if output.timedOut || output.status != 0 {
            let message = output.timedOut
                ? String(localized: "Refresh timed out. Check the app on your device.")
                : String(localized: "Auto-Refresh failed")
            reportFailure(message, output)
            let busy = String(data: output.stderr, encoding: .utf8)?.contains("already running") == true
            refreshFailure = busy ? String(localized: "Auto-Refresh is already running.") : message
        }
        await fetchStatus()
    }

    private func reportFailure(_ message: String, _ output: SubprocessRunner.Output) {
        let details = String(data: output.stderr, encoding: .utf8) ?? "[non-UTF-8 diagnostic]"
        logger.error("\(message, privacy: .public) (exit \(output.status ?? -1)): \(details, privacy: .private)")
    }

    @objc func handleOpenQuantloadly() {
        let cfg = NSWorkspace.OpenConfiguration(); cfg.activates = true
        NSWorkspace.shared.openApplication(at: mainAppURL, configuration: cfg)
    }
    @objc func handleRefreshNow() { Task { await runRefresh(force: true) } }
    @objc func handleQuit() { runner.terminateActiveRefresh(); NSApp.terminate(nil) }
}

@main
enum QuantloadlyDaemonEntry {
    @MainActor
    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = DaemonAppDelegate()
        app.delegate = delegate
        withExtendedLifetime(delegate) {
            app.run()
        }
    }
}
