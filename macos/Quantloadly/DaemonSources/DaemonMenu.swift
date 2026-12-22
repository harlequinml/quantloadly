import AppKit

/// Reads the summary line printed by `quantloadlyd refresh`
/// ("Refreshed 1 · Failed 0 · Skipped 2") and shows it in the user's language.
enum RefreshSummaryText {
    static func localized(from output: String) -> String? {
        guard let line = output.split(separator: "\n").last(where: { $0.hasPrefix("Refreshed ") }),
              let counts = counts(in: line) else { return nil }
        return String(localized: "Refreshed \(counts[0]) · Failed \(counts[1]) · Skipped \(counts[2])")
    }

    static func counts(in line: some StringProtocol) -> [Int]? {
        let counts = line.split(separator: " ").compactMap { Int($0) }
        return counts.count == 3 ? counts : nil
    }
}

extension DaemonAppDelegate {
    func rebuildMenu() {
        menu.removeAllItems()

        let headerTitle = statusHeaderTitle()
        let headerItem = NSMenuItem(title: headerTitle, action: nil, keyEquivalent: "")
        headerItem.isEnabled = false
        menu.addItem(headerItem)

        if statusFailure == nil, let apps = snapshot?.managedApps {
            let countItem = NSMenuItem(title: String(localized: "Managed apps: \(apps.count)"), action: nil, keyEquivalent: "")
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
        return String(localized: "Auto-Refresh: Automatic (< \(snap.refreshWindowHours)h)")
    }

    func canRefreshNow() -> Bool {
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
        if app.inputUnavailable == true { return String(localized: "Source IPA unavailable. Install it again in Quantloadly.") }
        if app.status == "fatal_error" { return String(localized: "Refresh paused. See details in Quantloadly.") }
        if snapshot?.deviceDiscoveryFailed == true { return String(localized: "Device status unavailable") }
        if snapshot?.devices.contains(where: { $0.udid == app.deviceUdid }) != true {
            return String(localized: "Connect the iPhone or iPad")
        }
        if app.lastError != nil { return String(localized: "Refresh failed. See details in Quantloadly.") }
        return expiryLabel(for: app.effectiveExpiry ?? app.profileExpiresAt)
    }

    func parseDate(_ isoString: String) -> Date? {
        let withFrac = ISO8601DateFormatter(); withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let standard = ISO8601DateFormatter(); standard.formatOptions = [.withInternetDateTime]
        return withFrac.date(from: isoString) ?? standard.date(from: isoString)
    }

    private func expiryLabel(for isoString: String) -> String {
        guard let date = parseDate(isoString) else {
            return String(localized: "Expires \(String(isoString.prefix(10)))")
        }
        let remaining = date.timeIntervalSinceNow
        if remaining <= 0 { return String(localized: "Expired") }
        if remaining < 86_400 {
            let hours = max(1, Int(ceil(remaining / 3600)))
            return hours == 1 ? String(localized: "Expires in 1 hour") : String(localized: "Expires in \(hours) hours")
        }
        let days = Int(ceil(remaining / 86_400))
        return days == 1 ? String(localized: "Expires in 1 day") : String(localized: "Expires in \(days) days")
    }

}
