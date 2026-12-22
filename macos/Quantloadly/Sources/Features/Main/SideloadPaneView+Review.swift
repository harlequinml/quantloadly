import SwiftUI
import UniformTypeIdentifiers

extension SideloadPaneView {
    var installationSummary: some View {
        QLSettingsSection("Review") {
            QLSettingsRow(vm.updateIdentity == nil ? "Bundle ID" : String(localized: "Update existing app"), subtitle: vm.finalBundleID) {
                if vm.usesAppleID {
                    Text("Estimated new App IDs: \(vm.estimatedNewIDs)").font(QLType.caption)
                }
            }
            if vm.signingMode != .exportIpa, let device = vm.devices.first(where: { $0.udid == vm.selectedDeviceUDID }) {
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Target device")) {
                    Text(vm.redactDeviceName(device.name, productType: device.productType, connection: device.connection))
                }
            }
            if vm.usesAppleID, let team = vm.developerTeams.first(where: { $0.id == vm.selectedTeamID }) {
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Apple Developer team")) {
                    Text(vm.redactTeamName(team.name, isPaid: team.isPaid))
                }
            }
            if vm.updateIdentity != nil {
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Auto-Refresh")) {
                    if vm.signingMode == .appleIdSideload && vm.autoRefresh {
                        Text("Use the new IPA").font(QLType.caption)
                    } else {
                        Text("Pause the old schedule").font(QLType.caption)
                    }
                }
            }
            if vm.signingMode != .normalInstall {
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Modifications"), subtitle: vm.signingSummary) {
                    Text("\(vm.modificationCount)").monospacedDigit()
                }
            }
            if vm.directP12 {
                ForEach(vm.includedPlugins) { plugin in
                    QLSettingsDivider()
                    QLSettingsRow(plugin.name, subtitle: vm.pluginProfiles[plugin.relativePath].map(vm.redactPath)
                        ?? (plugin.hasEmbeddedProfile == true
                            ? String(localized: "Embedded profile")
                            : String(localized: "Profile required"))) {
                        if vm.pluginProfiles[plugin.relativePath] != nil {
                            Button("Clear") { vm.pluginProfiles[plugin.relativePath] = nil }
                        }
                        Button("Choose profile…") {
                            let panel = NSOpenPanel()
                            panel.allowedContentTypes = [UTType(filenameExtension: "mobileprovision") ?? .data]
                            if panel.runModal() == .OK { vm.pluginProfiles[plugin.relativePath] = panel.url?.path }
                        }
                    }
                }
            }
            if vm.updateIdentity?.pending == true {
                Text("Check the installed version on your device before retrying.")
                    .foregroundStyle(QLPalette.toneColor(.warning, for: colorScheme))
                    .padding()
            }
            if let issue = vm.blockingIssue {
                Text(vm.redactDiagnostic(issue))
                    .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                    .font(QLType.caption)
                    .padding()
            }
        }
    }
}
