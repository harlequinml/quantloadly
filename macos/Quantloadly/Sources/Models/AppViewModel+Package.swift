import AppKit
import Foundation
import UniformTypeIdentifiers

enum IPAChooser {
    @MainActor static func open() -> URL? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "ipa") ?? .data]
        panel.allowsMultipleSelection = false
        return panel.runModal() == .OK ? panel.url : nil
    }
}

struct PackageEdits {
    let source: String
    let name: String
    let version: String
    let bundle: String
    let fileSharing: Bool
    let removeLimits: Bool
    let removed: Set<String>
    let overrides: [InfoPlistEntry]
    let tweaks: [String]
    let runtime: String
}

extension AppViewModel {
    var installButtonTitle: String {
        updateIdentity == nil ? String(localized: "Install") : String(localized: "Update")
    }

    var modificationCount: Int {
        [!customName.isEmpty, !customVersion.isEmpty, !customBundleId.isEmpty, enableFileSharing, removeDeviceLimitations]
            .filter { $0 }.count + removedPluginPaths.count + infoPlistEntries.count + tweakPaths.count
    }

    func clearPackageEdits() {
        if let source = preflight?.bundleId {
            previousEdits = modificationCount == 0 ? nil : PackageEdits(
                source: source, name: customName, version: customVersion, bundle: customBundleId,
                fileSharing: enableFileSharing, removeLimits: removeDeviceLimitations, removed: removedPluginPaths,
                overrides: infoPlistEntries, tweaks: tweakPaths, runtime: hookingRuntime
            )
        }
        customName = ""
        customVersion = ""
        appGroupList = ""
        customBundleId = ""
        enableFileSharing = false
        removeDeviceLimitations = false
        removedPluginPaths = []
        infoPlistEntries = []
        tweakPaths = []
        hookingRuntime = "ElleKit"
        pluginProfiles = [:]
        showReuseEdits = false
    }

    func reusePackageEdits() {
        guard let edits = previousEdits, edits.source == preflight?.bundleId else { return }
        customName = edits.name
        customVersion = edits.version
        customBundleId = edits.bundle
        enableFileSharing = edits.fileSharing
        removeDeviceLimitations = edits.removeLimits
        removedPluginPaths = edits.removed.intersection(preflight?.plugins.map(\.relativePath) ?? [])
        infoPlistEntries = edits.overrides
        tweakPaths = edits.tweaks
        hookingRuntime = edits.runtime
        showReuseEdits = false
    }

    var updateIdentity: InstallationDTO? {
        guard let source = preflight?.bundleId,
              [.normalInstall, .pkcs12, .appleIdSideload].contains(signingMode) else { return nil }
        let matching = installations.filter {
            $0.deviceUdid == selectedDeviceUDID &&
                ($0.originalBundleId.caseInsensitiveCompare(source) == .orderedSame ||
                 $0.signedBundleId.caseInsensitiveCompare(source) == .orderedSame)
        }
        return matching.first(where: { $0.teamId != nil }) ?? (signingMode == .appleIdSideload ? nil : matching.first)
    }

    var finalBundleID: String {
        guard let source = preflight?.bundleId else { return "" }
        if signingMode == .normalInstall { return source }
        if let saved = updateIdentity { return saved.signedBundleId }
        if !customBundleId.isEmpty { return customBundleId }
        if let override = infoPlistEntries.last(where: { $0.key == "CFBundleIdentifier" }) { return override.value }
        guard usesAppleID else { return source }
        guard let team = selectedTeamID else { return String(localized: "Choose a team") }
        return source.hasSuffix(".\(team)") ? source : "\(source).\(team)"
    }

    var includedPlugins: [PluginInfoDTO] {
        (preflight?.plugins ?? []).filter { plugin in
            !removedPluginPaths.contains { plugin.relativePath == $0 || plugin.relativePath.hasPrefix($0 + "/") }
        }
    }

    var estimatedNewIDs: Int {
        guard let saved = updateIdentity else { return 1 + includedPlugins.count }
        let source = preflight?.bundleId ?? ""
        return includedPlugins.filter { plugin in
            if saved.extensions[plugin.relativePath] != nil { return false }
            let mapped = plugin.bundleId.hasPrefix(source + ".")
                ? saved.signedBundleId + plugin.bundleId.dropFirst(source.count) : plugin.bundleId
            return !saved.extensions.values.contains(mapped)
        }.count
    }

    var directP12: Bool {
        signingMode == .pkcs12 || (signingMode == .exportIpa && exportSigned && exportSigning == .pkcs12)
    }

    var blockingIssue: String? {
        let device = devices.first { $0.udid == selectedDeviceUDID }
        if signingMode == .normalInstall {
            if let id = updateIdentity?.signedBundleId, id.caseInsensitiveCompare(finalBundleID) != .orderedSame {
                return String(localized: "Use the original signing method to keep the installed Bundle ID.")
            }
            return device?.connection == "local_mac" ? String(localized: "Normal install requires an iPhone or iPad.") : nil
        }
        if directP12 && includedPlugins.contains(where: {
            $0.hasEmbeddedProfile == false && pluginProfiles[$0.relativePath] == nil
        }) {
            return String(localized: "Choose a provisioning profile for each missing extension.")
        }
        if let error = preflight?.errors.first, !settings.ignorePreflightErrors { return error }
        if signingMode != .exportIpa && device?.connection != "local_mac" && usesAppleID {
            if device?.developerModeEnabled == false { return String(localized: "Enable Developer Mode on the device.") }
            if device?.paired == false { return String(localized: "Unlock the device and confirm Trust This Computer.") }
        }
        if let saved = updateIdentity {
            if usesAppleID, let team = selectedTeamID, team != saved.teamId {
                return String(localized: "Choose the original team to update this app.")
            }
            if !customBundleId.isEmpty && customBundleId != saved.signedBundleId {
                return String(localized: "Clear the custom Bundle ID to reuse the installed ID.")
            }
        }
        if (usesAppleID || updateIdentity != nil) && infoPlistEntries.contains(where: { $0.key == "CFBundleIdentifier" }) {
            return String(localized: "Use the Bundle ID field instead of editing CFBundleIdentifier.")
        }
        if infoPlistEntries.contains(where: { !$0.key.isEmpty && $0.valueType == "Int" && Int($0.value) == nil }) {
            return String(localized: "Enter a valid integer in Info.plist.")
        }
        return nil
    }

    func watchConnectedDevices() {
        guard supportsDeviceWatch, let client, deviceTask == nil else { return }
        deviceTask = Task { [weak self] in
            while !Task.isCancelled {
                do {
                    let events = try await client.deviceChanges()
                    for await _ in events {
                        try await Task.sleep(for: .milliseconds(300))
                        guard let self, !Task.isCancelled else { break }
                        await updateDeviceList(client)
                    }
                } catch {
                    if Task.isCancelled { break }
                }
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    func stopWatchingDevices() {
        deviceTask?.cancel()
        deviceTask = nil
        Task { await client?.stopWatchingDevices() }
    }

    func replaceSource(_ app: ManagedAppDTO) {
        guard let url = IPAChooser.open() else { return }
        Task { await inspectIPA(url: url, replacing: app) }
    }

    func exportDiagnostics() {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "Quantloadly-diagnostics.txt"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let rows = installLogs.map(Self.redactSensitiveDiagnostic)
        let summary = "Quantloadly · \(devices.count) devices · \(managedApps.count) managed apps\n"
        do {
            try (summary + rows.joined(separator: "\n")).write(to: url, atomically: true, encoding: .utf8)
        } catch { errorBanner = error.localizedDescription }
    }
}

extension AppViewModel {
    func checkTweakInputs() async -> Bool {
        let paths = tweakPaths
        let missing = await Task.detached(priority: .utility) {
            paths.contains { !FileManager.default.fileExists(atPath: $0) }
        }.value
        if missing || paths != tweakPaths {
            errorBanner = String(localized: "A selected tweak is missing. Choose it again.")
            return false
        }
        return true
    }
}
