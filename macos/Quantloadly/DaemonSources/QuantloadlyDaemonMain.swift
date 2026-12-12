import AppKit
import Foundation
import os
import UserNotifications

private struct DaemonDeviceDTO: Decodable, Sendable {
    let udid: String; let name: String; let connection: String
}

private struct DaemonManagedAppDTO: Decodable, Sendable {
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

private struct DaemonStatusSnapshot: Decodable, Sendable {
    let autoRefreshEnabled: Bool; let refreshIntervalMinutes: Int?; let refreshWindowHours: Int
    let dueConnectedCount: Int; let showMenuBarIcon: Bool?
    let privacyMode: Bool?
    let notificationsEnabled: Bool?
    let deviceDiscoveryFailed: Bool?
    let devices: [DaemonDeviceDTO]; let managedApps: [DaemonManagedAppDTO]
    enum CodingKeys: String, CodingKey {
        case devices; case autoRefreshEnabled = "auto_refresh_enabled"
        case refreshIntervalMinutes = "refresh_interval_minutes"; case refreshWindowHours = "refresh_window_hours"
        case dueConnectedCount = "due_connected_count"; case showMenuBarIcon = "show_menu_bar_icon"
        case managedApps = "managed_apps"
        case privacyMode = "privacy_mode"
        case notificationsEnabled = "notifications_enabled"
        case deviceDiscoveryFailed = "device_discovery_failed"
    }
}

@MainActor
private final class DaemonAppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let runner = SubprocessRunner()
    private let logger = Logger(subsystem: "com.quantloadly.app.daemon", category: "Auto-Refresh")
    private var statusItem: NSStatusItem?
    private let menu = NSMenu()
    private var snapshot: DaemonStatusSnapshot?
    private var isRefreshing = false
    private var statusFailure: String?
    private var refreshFailure: String?
    private var lastSummary: String?
    private var checkingNotifications = false
    private var statusRequest = 0
    private var pollTask: Task<Void, Never>?
    private var settingsUpdate: Task<Void, Never>?
    private var wakeWaiter: CheckedContinuation<Void, Never>?

    private var mainAppURL: URL {
        Bundle.main.bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
    }

    private var quantloadlydPath: String {
        mainAppURL.appendingPathComponent("Contents/MacOS/quantloadlyd").path
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let myPID = ProcessInfo.processInfo.processIdentifier
        let others = NSRunningApplication
            .runningApplications(withBundleIdentifier: "com.quantloadly.app.daemon")
            .filter { $0.processIdentifier != myPID }
        if !others.isEmpty {
            NSApp.terminate(nil)
            return
        }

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
        signalWake()
        runner.terminateActiveRefresh()
    }

    @objc private func handleMenuBarIconNotification(_ notification: Notification) {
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
        await withCheckedContinuation { continuation in wakeWaiter = continuation }
    }

    private func signalWake() { wakeWaiter?.resume(); wakeWaiter = nil }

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
        Task {
            await fetchStatus()
            setMenuBarIconVisible(snapshot?.showMenuBarIcon ?? true)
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
                    let sleepSecs = self.nextPollIntervalSeconds()
                    try? await Task.sleep(for: .seconds(sleepSecs))
                }
                guard !Task.isCancelled else { break }
                guard !self.isRefreshing else { continue }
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

    private func nextPollIntervalSeconds() -> Int {
        if snapshot?.refreshIntervalMinutes == 1 {
            return 30
        }
        // Auto-Refresh works against a multi-day expiry window (default 120 hours). A five-minute
        // check is plenty and cuts idle wakeups and CLI process churn by 5x.
        return 300
    }

    @discardableResult
    private func fetchStatus() async -> Bool {
        statusRequest += 1
        let request = statusRequest
        let output = await runner.run(
            binaryPath: quantloadlydPath,
            arguments: ["cli", "status", "--json"],
            timeout: 20
        )
        guard request == statusRequest, !Task.isCancelled else { return false }
        if output.status == 0, !output.timedOut,
           let decoded = try? JSONDecoder().decode(DaemonStatusSnapshot.self, from: output.stdout) {
            snapshot = decoded
            Task { await self.notifyIfNeeded(decoded) }
            statusFailure = nil
            return true
        }
        let message = output.timedOut ? "Status check timed out" : "Auto-Refresh status unavailable"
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
        lastSummary = String(data: output.stdout, encoding: .utf8)?
            .split(separator: "\n").last(where: { $0.hasPrefix("Refreshed ") }).map(String.init)
        if output.timedOut || output.status != 0 {
            let message = output.timedOut ? "Refresh timed out. Check the app on your device." : String(localized: "Auto-Refresh failed")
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

    private func rebuildMenu() {
        menu.removeAllItems()

        let headerTitle = statusHeaderTitle()
        let headerItem = NSMenuItem(title: headerTitle, action: nil, keyEquivalent: "")
        headerItem.isEnabled = false
        menu.addItem(headerItem)

        if statusFailure == nil, let apps = snapshot?.managedApps {
            let countItem = NSMenuItem(title: "Managed apps: \(apps.count)", action: nil, keyEquivalent: "")
            countItem.isEnabled = false
            menu.addItem(countItem)

            for app in apps.prefix(8) {
                let line = "  \(app.appName) — \(refreshStatus(for: app))"
                let item = NSMenuItem(title: line, action: nil, keyEquivalent: "")
                item.isEnabled = false
                menu.addItem(item)
            }
        }

        if let lastSummary {
            let item = NSMenuItem(title: lastSummary, action: nil, keyEquivalent: "")
            item.isEnabled = false
            menu.addItem(item)
        }
        let scheduleItem = NSMenuItem(title: scheduleTitle(), action: nil, keyEquivalent: "")
        scheduleItem.isEnabled = false
        menu.addItem(scheduleItem)

        menu.addItem(.separator())

        let openItem = NSMenuItem(title: String(localized: "Open Quantloadly"), action: #selector(handleOpenQuantloadly), keyEquivalent: "")
        openItem.target = self
        menu.addItem(openItem)

        let refreshItem = NSMenuItem(
            title: isRefreshing ? String(localized: "Refreshing…") : String(localized: "Refresh all now"),
            action: #selector(handleRefreshNow),
            keyEquivalent: ""
        )
        refreshItem.target = self
        refreshItem.isEnabled = canRefreshNow()
        menu.addItem(refreshItem)

        menu.addItem(.separator())

        let quitItem = NSMenuItem(title: String(localized: "Quit Auto-Refresh helper"), action: #selector(handleQuit), keyEquivalent: "")
        quitItem.target = self
        menu.addItem(quitItem)
    }

    private func connectionLabel(_ raw: String) -> String {
        switch raw {
        case "usb": return "USB"
        case "wifi": return "Wi-Fi"
        case "local_mac": return "Local Mac"
        default: return raw.uppercased()
        }
    }

    private func statusHeaderTitle() -> String {
        if isRefreshing {
            return String(localized: "Refreshing apps…")
        }
        if let failure = statusFailure ?? refreshFailure { return failure }
        if snapshot?.deviceDiscoveryFailed == true { return String(localized: "Device discovery unavailable") }
        if let dev = snapshot?.devices.first {
            let name = snapshot?.privacyMode == true ? "iPhone / iPad" : dev.name
            return "\(name) · \(connectionLabel(dev.connection))"
        }
        return String(localized: "Waiting for iPhone or iPad…")
    }

    private func scheduleTitle() -> String {
        if statusFailure != nil { return String(localized: "Open Quantloadly for details") }
        guard let snap = snapshot else {
            return String(localized: "Auto-Refresh: Checking…")
        }
        guard snap.autoRefreshEnabled else {
            return String(localized: "Auto-Refresh: Disabled")
        }
        if let mins = snap.refreshIntervalMinutes {
            return "Auto-Refresh: Every \(mins) min"
        }
        return "Auto-Refresh: Automatic (< \(snap.refreshWindowHours)h)"
    }

    private func canRefreshNow() -> Bool {
        guard !isRefreshing, statusFailure == nil, let snap = snapshot, snap.deviceDiscoveryFailed != true else {
            return false
        }
        let connectedUDIDs = Set(snap.devices.map(\.udid))
        return snap.managedApps.contains { $0.autoRefresh && $0.status == "active"
                && $0.inputUnavailable != true && connectedUDIDs.contains($0.deviceUdid) }
    }

    private func refreshStatus(for app: DaemonManagedAppDTO) -> String {
        if app.status == "pending" { return String(localized: "Check the installed version on your device.") }
        if app.status == "replaced" { return String(localized: "Saved IPA replaced. Refresh paused.") }
        if !app.autoRefresh || snapshot?.autoRefreshEnabled == false {
            return expiryLabel(for: app.effectiveExpiry ?? app.profileExpiresAt)
        }
        if app.status == "needs_reauth" { return String(localized: "Sign in again in Quantloadly") }
        if app.inputUnavailable == true { return "Source IPA unavailable. Install it again in Quantloadly." }
        if app.status == "fatal_error" { return String(localized: "Refresh paused. See details in Quantloadly.") }
        if snapshot?.deviceDiscoveryFailed == true { return "Device status unavailable" }
        if snapshot?.devices.contains(where: { $0.udid == app.deviceUdid }) != true {
            return String(localized: "Connect the iPhone or iPad")
        }
        if app.lastError != nil { return "Refresh failed. See details in Quantloadly." }
        return expiryLabel(for: app.effectiveExpiry ?? app.profileExpiresAt)
    }

    private func parseDate(_ isoString: String) -> Date? {
        let withFrac = ISO8601DateFormatter(); withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let standard = ISO8601DateFormatter(); standard.formatOptions = [.withInternetDateTime]
        return withFrac.date(from: isoString) ?? standard.date(from: isoString)
    }

    private func expiryLabel(for isoString: String) -> String {
        guard let date = parseDate(isoString) else {
            return "Expires \(isoString.prefix(10))"
        }
        let remaining = date.timeIntervalSinceNow
        if remaining <= 0 { return String(localized: "Expired") }
        if remaining < 86_400 {
            let hours = max(1, Int(ceil(remaining / 3600)))
            return hours == 1 ? "Expires in 1 hour" : "Expires in \(hours) hours"
        }
        let days = Int(ceil(remaining / 86_400))
        return days == 1 ? "Expires in 1 day" : "Expires in \(days) days"
    }

    @objc private func handleOpenQuantloadly() {
        let cfg = NSWorkspace.OpenConfiguration(); cfg.activates = true
        NSWorkspace.shared.openApplication(at: mainAppURL, configuration: cfg)
    }
    @objc private func handleRefreshNow() { Task { await runRefresh(force: true) } }
    @objc private func handleQuit() { runner.terminateActiveRefresh(); NSApp.terminate(nil) }
}

@main
enum QuantloadlyDaemonEntry {
    @MainActor
    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = DaemonAppDelegate()
        app.delegate = delegate
        app.run()
    }
}
