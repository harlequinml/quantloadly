import SwiftUI

extension DevicesAndAppsView {
    var installedOnDeviceTab: some View {
        ScrollView {
            QLSettingsContainer {
                HStack(spacing: QLSpacing.sm) {
                    installedSearchField
                    Button {
                        Task { await vm.loadInstalledDeviceApps() }
                    } label: {
                        HStack(spacing: 5) {
                            QLIconView(.refresh, size: 13)
                            Text("Reload")
                        }
                    }
                    .disabled(vm.isLoadingDeviceApps)
                }

                QLSettingsSection("Installed on device") {
                    installedAppsListContent
                }
            }
        }
        .qlTopProgressiveBlur()
    }

    private var installedSearchField: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        return HStack(spacing: QLSpacing.sm) {
            QLIconView(.search, size: 13)
                .foregroundStyle(.secondary)
            TextField("Filter apps", text: $searchText)
                .textFieldStyle(.plain)
                .font(.system(size: 13))
            if !searchText.isEmpty {
                Button {
                    searchText = ""
                } label: {
                    QLIconView(.close, size: 11)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.borderless)
                .help("Clear filter")
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(QLPalette.cardSurface(for: colorScheme), in: shape)
        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
    }

    @ViewBuilder
    private var installedAppsListContent: some View {
        if vm.isLoadingDeviceApps {
            ProgressView("Loading apps from device…")
                .frame(maxWidth: .infinity)
                .padding(.vertical, 36)
        } else if filteredDeviceApps.isEmpty {
            VStack(spacing: QLSpacing.sm) {
                QLIconView(.devices, size: 28)
                    .foregroundStyle(.secondary)
                Text("No user apps found")
                    .font(.system(size: 14, weight: .medium))
                Text("Connect and unlock your iPhone or iPad, then click Reload")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 36)
        } else {
            ForEach(Array(filteredDeviceApps.enumerated()), id: \.element.id) { idx, app in
                if idx > 0 { QLSettingsDivider() }
                HStack(spacing: QLSpacing.md) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(app.name)
                            .font(.system(size: 13, weight: .medium))
                        Text(app.bundleId)
                            .font(.system(size: 11, weight: .regular, design: .monospaced))
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    if let ver = app.version {
                        Text("v\(ver)")
                            .font(.system(size: 11, weight: .regular, design: .monospaced))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
            }
        }
    }

    var pairingTab: some View {
        let pairingDeviceSubtitle = isSelectedIOS
            ? currentDeviceLabel
            : "Select a connected iPhone or iPad to export its pairing record"

        return ScrollView {
            QLSettingsContainer {
                QLSettingsSection("Pairing file (.mobiledevicepairing)") {
                    QLSettingsRow("Target device", subtitle: pairingDeviceSubtitle) {
                        QLStatusDot(active: isSelectedIOS, size: 7)
                    }
                    QLSettingsDivider()
                    QLSettingsRow(
                        "On-device JIT pairing",
                        subtitle: "Export pairing record for StikDebug or SideStore on iOS 26 and 27"
                    ) {
                        Button("Export pairing file…") {
                            Task { await vm.exportPairingForSelectedDevice() }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(!isSelectedIOS)
                    }
                }
            }
        }
        .qlTopProgressiveBlur()
    }
}
