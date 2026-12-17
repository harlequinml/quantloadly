import AppKit
import Darwin
import Foundation

extension AppViewModel {
    @discardableResult
    public func saveSettings() async -> Bool {
        guard settingsLoaded, let client else { return false }
        settingsRevision &+= 1
        let expectedRevision = settingsRevision
        settings.privacyMode = isPrivacyMode
        let snapshot = settings
        do {
            try await client.setSettings(snapshot)
        } catch {
            errorBanner = error.localizedDescription
            if settingsRevision == expectedRevision,
               let restored = try? await client.getSettings(),
               settingsRevision == expectedRevision {
                settings = restored
                isPrivacyMode = restored.privacyMode
            }
            return false
        }
        DistributedNotificationCenter.default().postNotificationName(
            Notification.Name("com.quantloadly.app.menuBarIconChanged"),
            object: nil,
            userInfo: nil,
            deliverImmediately: true
        )
        return true
    }

    public func removeAccount(_ appleId: String, keepSigningKeys: Bool) async {
        guard let client, !isJobBusy else { return }
        do {
            try await client.removeAccount(appleId: appleId, keepSigningKeys: keepSigningKeys)
            accounts.removeAll { $0.appleId == appleId }
            if selectedAppleId == appleId { selectedAppleId = accounts.first?.appleId }
            await refreshAll()
        } catch {
            errorBanner = error.localizedDescription
        }
    }

    public func checkAnisetteServer() async -> AnisetteCheckResult {
        guard let client else {
            return AnisetteCheckResult(text: String(localized: "Daemon unavailable"), outcome: .failed)
        }
        do {
            let url = try await client.checkAnisetteServer()
            return AnisetteCheckResult(text: String(localized: "Reachable: \(url)"), outcome: .succeeded)
        } catch {
            return AnisetteCheckResult(
                text: String(localized: "Check failed: \(error.localizedDescription)"),
                outcome: .failed
            )
        }
    }

    @discardableResult
    public func resetAnisette() async -> Bool {
        guard let client else { return false }
        do { try await client.resetAnisette() } catch { errorBanner = error.localizedDescription; return false }
        await refreshAll()
        appendLog("Anisette state reset")
        return true
    }

    public func exportPairingForSelectedDevice() async {
        guard let client, let udid = selectedDeviceUDID else { return }
        let warning = NSAlert()
        warning.messageText = String(localized: "Export device pairing file?")
        warning.informativeText = String(
            localized: "This file contains credentials that let another app connect as a trusted computer."
        ) + " " + String(localized: "Only share it with apps and people you trust.")
        warning.addButton(withTitle: String(localized: "Export"))
        warning.addButton(withTitle: String(localized: "Cancel"))
        guard warning.runModal() == .alertFirstButtonReturn else { return }
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "pairing.mobiledevicepairing"
        guard panel.runModal() == .OK, let destination = panel.url else { return }

        do {
            let data = try await client.exportPairingFile(udid: udid, confirmed: true)
            try Self.writePairingFile(data, to: destination)
            appendLog("Exported pairing file")
        } catch {
            errorBanner = error.localizedDescription
        }
    }

    private static func writePairingFile(_ data: Data, to destination: URL) throws {
        let files = FileManager.default
        let directory = destination.deletingLastPathComponent().appendingPathComponent(".quantloadly-\(UUID())")
        try files.createDirectory(at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? files.removeItem(at: directory) }
        let staged = directory.appendingPathComponent("pairing")
        try data.write(to: staged, options: .withoutOverwriting)
        try files.setAttributes([.posixPermissions: 0o600], ofItemAtPath: staged.path)
        guard Darwin.rename(staged.path, destination.path) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
    }

    public func loadInstalledDeviceApps() async {
        let request = UUID()
        installedAppsID = request
        guard let client, let udid = selectedDeviceUDID else {
            isLoadingDeviceApps = false
            installedDeviceApps = []
            return
        }
        isLoadingDeviceApps = true
        defer { if installedAppsID == request { isLoadingDeviceApps = false } }
        do {
            let apps = try await client.listInstalledDeviceApps(udid: udid)
            guard installedAppsID == request, selectedDeviceUDID == udid else { return }
            installedDeviceApps = apps
        } catch {
            guard installedAppsID == request, selectedDeviceUDID == udid else { return }
            installedDeviceApps = []
            appendLog("Failed listing device apps: \(error.localizedDescription)")
        }
    }

    public func toggleManagedAppAutoRefresh(id: String, enabled: Bool) async {
        guard let client else { return }
        do { try await client.setAppAutoRefresh(id: id, enabled: enabled) } catch { errorBanner = error.localizedDescription }
        await refreshAll()
    }

    public func removeManagedApp(id: String) async {
        guard let client else { return }
        do { try await client.removeManagedApp(id: id) } catch { errorBanner = error.localizedDescription }
        await refreshAll()
    }
}

/// Outcome of an Anisette server test, shown in Settings. The view picks the colour.
public struct AnisetteCheckResult: Equatable, Sendable {
    public enum Outcome: Equatable, Sendable {
        case succeeded
        case failed
        case informational
    }

    public let text: String
    public let outcome: Outcome

    public init(text: String, outcome: Outcome) {
        self.text = text
        self.outcome = outcome
    }
}
