import AppKit
import Foundation

extension AppViewModel {
    public var signingSummary: String {
        if usesAppleID && reuseDevelopmentP12 { return String(localized: "Apple ID with imported development key") }
        guard signingMode == .exportIpa else { return signingMode.label }
        return exportSigned ? String(localized: "Export with \(exportSigning.rawValue) signing") : String(localized: "Unsigned export")
    }

    public var anisetteProviderTitle: String {
        switch settings.anisetteMode {
        case "sidestore": return "SideStore"
        case "jkcoxson": return "jkcoxson"
        case "iloader": return "iLoader"
        default: return String(localized: "Automatic")
        }
    }

    public var anisetteProviderHosts: String {
        let servers = settings.anisetteServerLists?[settings.anisetteMode] ?? []
        return servers.compactMap { URL(string: $0)?.host }.joined(separator: ", ")
    }

    public func allowRemoteAnisette() async {
        settings.remoteConsentAccepted = true
        if !(await saveSettings()) {
            settings.remoteConsentAccepted = false
            authError = errorBanner
        }
    }

    public func loadDeveloperTeams() async {
        guard let client, let account = selectedAppleId else { return }
        guard settings.remoteConsentAccepted else {
            errorBanner = String(localized: "Allow Remote Anisette in Settings to check Apple Developer teams")
            return
        }
        do {
            let teams = try await client.listDeveloperTeams(appleId: account)
            guard account == selectedAppleId else { return }
            developerTeams = teams
            if !teams.contains(where: { $0.id == selectedTeamID }) {
                selectedTeamID = teams.count == 1 ? teams.first?.id : nil
            }
            if let old = updateIdentity?.teamId, teams.contains(where: { $0.id == old }) { selectedTeamID = old }
            if teams.isEmpty { errorBanner = String(localized: "No Apple Developer team is available for this account") }
        } catch {
            guard account == selectedAppleId else { return }
            developerTeams = []
            selectedTeamID = nil
            errorBanner = error.localizedDescription
        }
    }

    public func deviceDisplayName(for udid: String) -> String {
        if let dev = devices.first(where: { $0.udid == udid }) {
            return dev.name
        }
        if let cached = knownDeviceNames[udid] {
            return cached
        }
        return "iPhone"
    }

    func loadIcon(bundleId: String) async {
        guard cachedIcons[bundleId] == nil else { return }
        let sanitized = bundleId.map { ch -> Character in
            (ch.isASCII && (ch.isLetter || ch.isNumber || ch == "." || ch == "-" || ch == "_")) ? ch : "_"
        }
        let path = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/Quantloadly/icons/\(String(sanitized)).png")
        let data = await Task.detached(priority: .utility) { try? Data(contentsOf: path) }.value
        guard !Task.isCancelled, cachedIcons[bundleId] == nil, let data, let image = NSImage(data: data) else { return }
        cachedIcons[bundleId] = image
    }

    func clearIPASelection() {
        inspectionID = UUID()
        clearPackageEdits()
        selectedIPAPath = nil
        preflight = nil
        currentAppIcon = nil
    }

    public func inspectIPA(url: URL, replacing app: ManagedAppDTO? = nil) async {
        guard let client else { return }
        let requestID = UUID()
        inspectionID = requestID
        clearPackageEdits()
        selectedIPAPath = url.path
        preflight = nil
        removedPluginPaths = []
        currentAppIcon = nil
        errorBanner = nil
        do {
            let report = try await client.inspectIPA(
                path: url.path,
                ignorePreflight: settings.ignorePreflightErrors
            )
            guard inspectionID == requestID else { return }
            if let app {
                guard report.bundleId == (app.originalBundleId ?? app.signedBundleId) else {
                    errorBanner = String(localized: "Choose an IPA with the same original Bundle ID.")
                    selectedIPAPath = nil
                    return
                }
                selectedDeviceUDID = app.deviceUdid
                signingMode = .appleIdSideload
                selectedAppleId = app.appleId
                autoRefresh = true
                navigateToInstall = true
            }
            self.preflight = report
            showReuseEdits = previousEdits?.source == report.bundleId
            if !showReuseEdits { previousEdits = nil }
            if let team = updateIdentity?.teamId, developerTeams.contains(where: { $0.id == team }) {
                selectedTeamID = team
            }
            if let b64 = report.iconBase64,
               let data = Data(base64Encoded: b64),
               let img = NSImage(data: data) {
                self.currentAppIcon = img
                self.cachedIcons[report.bundleId] = img
            }
            appendLog("Inspected \(report.displayName) (\(report.bundleId))")
        } catch {
            guard inspectionID == requestID else { return }
            self.errorBanner = error.localizedDescription
            appendLog("IPA inspection failed: \(error.localizedDescription)")
        }
    }

    public func setHookingRuntimePath(_ path: String) {
        hookingRuntimePath = path
        if path.isEmpty {
            UserDefaults.standard.removeObject(forKey: "ql.hookingRuntimePath")
        } else {
            UserDefaults.standard.set(path, forKey: "ql.hookingRuntimePath")
        }
    }
}
