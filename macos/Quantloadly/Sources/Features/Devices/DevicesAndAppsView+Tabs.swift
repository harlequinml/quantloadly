import AppKit
import SwiftUI

extension DevicesAndAppsView {
    var installedOnDeviceTab: some View {
        ScrollView {
            QLSettingsContainer {
                QLSettingsSection("Installed on device") {
                    reloadAppsButton
                } content: {
                    installedCardContent
                }
            }
        }
        .qlTopProgressiveBlur(height: 120)
    }

    private var reloadAppsButton: some View {
        Button {
            Task { await vm.loadInstalledDeviceApps() }
        } label: {
            HStack(spacing: QLSpacing.xs) {
                QLIconView(.refresh, size: QLIconSize.micro)
                Text("Reload")
            }
        }
        .controlSize(.small)
        .disabled(vm.isLoadingDeviceApps)
    }

    @ViewBuilder
    private var installedCardContent: some View {
        if !vm.installedDeviceApps.isEmpty || !searchText.isEmpty {
            embeddedSearchRow
            QLSettingsDivider()
        }
        installedAppsListContent
    }

    private var embeddedSearchRow: some View {
        HStack(spacing: QLSpacing.sm) {
            QLIconView(.search, size: QLIconSize.micro)
                .foregroundStyle(.secondary)
            TextField("Filter apps", text: $searchText)
                .textFieldStyle(.plain)
                .font(QLType.body)
            if !searchText.isEmpty {
                QLIconButton(icon: .close, help: String(localized: "Clear filter")) {
                    searchText = ""
                }
            }
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.md)
        .frame(minHeight: 44)
    }

    @ViewBuilder
    private var installedAppsListContent: some View {
        if vm.isLoadingDeviceApps {
            ProgressView("Loading apps…")
                .frame(maxWidth: .infinity)
                .padding(.vertical, 40)
        } else if filteredDeviceApps.isEmpty {
            VStack(spacing: QLSpacing.sm) {
                QLEmptyIconWell(.devices)
                Text(searchText.isEmpty ? "No user apps found" : "No matching apps")
                    .font(QLType.bodyMedium)
                Text(
                    searchText.isEmpty
                        ? "Connect and unlock your iPhone or iPad, then click Reload"
                        : "Try clearing the filter to view all installed apps"
                )
                .font(QLType.caption)
                .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 40)
            .padding(.horizontal, QLSpacing.lg)
        } else {
            ForEach(Array(filteredDeviceApps.enumerated()), id: \.element.id) { idx, app in
                if idx > 0 { QLSettingsDivider() }
                installedAppRow(app)
            }
        }
    }

    private func installedAppRow(_ app: InstalledAppDTO) -> some View {
        HoverRow {
            HStack(spacing: QLSpacing.md) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(app.name)
                        .font(QLType.bodyMedium)
                    Text(app.bundleId)
                        .font(QLType.mono)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if let ver = app.version {
                    Text("v\(ver)")
                        .font(QLType.mono)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.md)
            .frame(minHeight: 44)
        }
        .contextMenu {
            Button("Copy Bundle ID") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(app.bundleId, forType: .string)
            }
        }
    }

    var pairingTab: some View {
        let pairingDeviceSubtitle = isSelectedIOS
            ? currentDeviceLabel
            : String(localized: "Select a connected iPhone or iPad to export its pairing record")

        return ScrollView {
            QLSettingsContainer {
                QLSettingsSection("Pairing file (.mobiledevicepairing)") {
                    QLSettingsRow(String(localized: "Target device"), subtitle: pairingDeviceSubtitle) {
                        QLStatusDot(active: isSelectedIOS)
                    }
                    QLSettingsDivider()
                    QLSettingsRow(
                        String(localized: "On-device JIT pairing"),
                        subtitle: String(localized: "Export pairing record for StikDebug or SideStore on iOS 26 and later")
                    ) {
                        Button("Export pairing file…") {
                            Task { await vm.exportPairingForSelectedDevice() }
                        }
                        .buttonStyle(.qlPrimary)
                        .disabled(!isSelectedIOS)
                    }
                }
            }
        }
        .qlTopProgressiveBlur(height: 120)
    }
}
