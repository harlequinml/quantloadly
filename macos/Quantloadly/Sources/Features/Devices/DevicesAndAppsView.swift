import SwiftUI

public struct DevicesAndAppsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.dismiss) private var dismiss
    @Bindable var vm: AppViewModel
    public let isEmbedded: Bool
    @State private var selectedTab: Int = 0
    @State private var searchText: String = ""

    public init(vm: AppViewModel, isEmbedded: Bool = true) {
        self.vm = vm
        self.isEmbedded = isEmbedded
    }

    private var currentDeviceLabel: String {
        if let dev = vm.devices.first(where: { $0.udid == vm.selectedDeviceUDID }) {
            let conn = dev.connection == "wifi" ? "Wi-Fi" : dev.connection.uppercased()
            return "\(dev.name) · \(conn)"
        }
        if let name = vm.connectedIOSDeviceName {
            return "\(name) · Connected"
        }
        return "No iPhone connected"
    }

    private var filteredDeviceApps: [InstalledAppDTO] {
        if searchText.isEmpty { return vm.installedDeviceApps }
        return vm.installedDeviceApps.filter {
            $0.name.localizedCaseInsensitiveContains(searchText)
                || $0.bundleId.localizedCaseInsensitiveContains(searchText)
        }
    }

    public var body: some View {
        VStack(spacing: 0) {
            if !isEmbedded {
                standaloneHeader
                Divider()
            }

            HStack(spacing: QLSpacing.md) {
                Picker("", selection: $selectedTab) {
                    Text("Auto-Refresh (\(vm.managedApps.count))").tag(0)
                    Text("Installed").tag(1)
                    Text("Pairing (JIT)").tag(2)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.md)

            Divider()

            Group {
                if selectedTab == 0 {
                    managedAppsTab
                } else if selectedTab == 1 {
                    installedOnDeviceTab
                } else {
                    pairingTab
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if !isEmbedded {
                Divider()
                standaloneFooter
            }
        }
        .frame(
            minWidth: isEmbedded ? nil : 720,
            minHeight: isEmbedded ? nil : 480
        )
        .task {
            await vm.refreshAll()
            await vm.loadInstalledDeviceApps()
        }
        .onChange(of: selectedTab) { _, tab in
            if tab == 1 {
                Task { await vm.loadInstalledDeviceApps() }
            }
        }
    }

    private var standaloneHeader: some View {
        HStack {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Apps & devices")
                    .font(.system(size: 16, weight: .semibold))
                HStack(spacing: QLSpacing.sm) {
                    QLStatusDot(active: vm.hasConnectedIOSDevice, size: 8)
                    Text(currentDeviceLabel)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            Spacer()
        }
        .padding(.horizontal, QLSpacing.xl)
        .padding(.vertical, QLSpacing.lg)
    }

    private var standaloneFooter: some View {
        HStack {
            Spacer()
            Button("Close") { dismiss() }
                .keyboardShortcut(.cancelAction)
                .buttonStyle(.borderedProminent)
        }
        .padding(.horizontal, QLSpacing.xl)
        .padding(.vertical, QLSpacing.md)
    }

    private var managedAppsTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: QLSpacing.lg) {
                QLSettingsSection("Managed apps") {
                    if let error = vm.deviceDiscoveryError {
                        Text(error).font(.caption).textSelection(.enabled)
                    } else if let checked = vm.lastDeviceCheck {
                        Text("Devices checked \(checked.formatted(date: .omitted, time: .shortened))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if vm.recoveryJobId != nil {
                        Button("Reconnect to job", action: vm.reconnectToJob)
                    }
                    if vm.canCheckInstallation {
                        Button("Check installation on device") {
                            Task { await vm.verifyInstallationOnDevice() }
                        }
                    }
                    HStack(spacing: QLSpacing.sm) {
                        if vm.deviceDiscoveryError != nil {
                            QLSpecBadge("Device discovery failed")
                        } else if !vm.hasConnectedIOSDevice && !vm.managedApps.isEmpty {
                            QLSpecBadge("Waiting for iPhone")
                        } else if let mins = vm.settings.refreshIntervalMinutes,
                                  vm.settings.autoRefreshEnabled {
                            QLSpecBadge("Every \(mins) min")
                        }
                        Button("Refresh All Now") {
                            Task { await vm.triggerRefreshNow(force: true) }
                        }
                        .controlSize(.small)
                        .disabled(
                            !vm.hasConnectedIOSDevice
                                || vm.activeJobId != nil
                                || vm.managedApps.isEmpty
                        )
                    }
                } content: {
                    if vm.managedApps.isEmpty {
                        VStack(spacing: QLSpacing.sm) {
                            Image(systemName: "arrow.triangle.2.circlepath")
                                .font(.system(size: 28, weight: .regular))
                                .foregroundStyle(.secondary)
                            Text("No managed apps")
                                .font(.system(size: 14, weight: .medium))
                            Text("Apps installed with Auto-Refresh appear here with 7-day signing countdowns")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .multilineTextAlignment(.center)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 36)
                        .padding(.horizontal, QLSpacing.lg)
                    } else {
                        ForEach(Array(vm.managedApps.enumerated()), id: \.element.id) { idx, app in
                            if idx > 0 { QLSettingsDivider() }
                            managedAppRow(app)
                        }
                    }
                }
            }
            .padding(QLSpacing.xl)
        }
    }

    private func managedAppRow(_ app: ManagedAppDTO) -> some View {
        let expiry = QLFormat.expiryInfo(for: app.profileExpiresAt)
        let connected = vm.isDeviceConnected(app.deviceUdid)
        let expiryColor: Color = expiry.tone == .neutral
            ? .primary
            : QLPalette.toneColor(expiry.tone, for: colorScheme)

        return HStack(spacing: QLSpacing.md) {
            appIconView(for: app)

            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                HStack(spacing: QLSpacing.sm) {
                    Text(app.appName)
                        .font(.system(size: 13, weight: .medium))
                        .lineLimit(1)
                    devicePill(name: vm.deviceDisplayName(for: app.deviceUdid), connected: connected)
                }
                Text("\(app.signedBundleId) · \(vm.redact(app.appleId))")
                    .font(.system(size: 11, weight: .regular, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                if let err = app.lastError, !err.isEmpty {
                    Text(err)
                        .font(.caption2)
                        .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                        .lineLimit(1)
                }
            }

            Spacer(minLength: QLSpacing.md)

            VStack(alignment: .trailing, spacing: 2) {
                Text(expiry.text)
                    .font(.system(size: 12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(expiryColor)
                if let refreshed = app.lastRefreshedAt, let local = QLFormat.formattedLocalRefresh(refreshed) {
                    Text("Last renewed \(local)")
                        .font(.system(size: 11, weight: .regular, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                } else {
                    Text(app.status.capitalized)
                        .font(.system(size: 11, weight: .regular, design: .monospaced))
                        .foregroundStyle(.secondary)
                }
            }

            Toggle("", isOn: Binding(
                get: { app.autoRefresh },
                set: { enabled in
                    Task { await vm.toggleManagedAppAutoRefresh(id: app.id, enabled: enabled) }
                }
            ))
            .toggleStyle(.switch)
            .labelsHidden()
            .help("Enable Auto-Refresh for \(app.appName)")

            Button(role: .destructive) {
                Task { await vm.removeManagedApp(id: app.id) }
            } label: {
                Image(systemName: "trash")
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .help("Remove from Auto-Refresh")
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.md)
    }

    private func appIconView(for app: ManagedAppDTO) -> some View {
        Group {
            if let icon = vm.iconForApp(bundleId: app.originalBundleId ?? app.signedBundleId) {
                Image(nsImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFill()
                    .frame(width: 36, height: 36)
                    .clipShape(RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
                            .strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.5)
                    )
            } else {
                ZStack {
                    RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
                        .fill(QLPalette.raisedSurface(for: colorScheme))
                        .overlay(
                            RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
                                .strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 1)
                        )
                    Image(systemName: "app")
                        .font(.system(size: 16, weight: .regular))
                        .foregroundStyle(.secondary)
                }
                .frame(width: 36, height: 36)
            }
        }
    }

    private func devicePill(name: String, connected: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        return HStack(spacing: QLSpacing.xs) {
            QLStatusDot(active: connected, size: 6)
            Text(name)
                .font(.system(size: 11, weight: .regular))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .padding(.horizontal, QLSpacing.sm)
        .padding(.vertical, 2)
        .background(QLPalette.raisedSurface(for: colorScheme), in: shape)
        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 1))
    }

    private var installedOnDeviceTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: QLSpacing.lg) {
                HStack(spacing: QLSpacing.sm) {
                    TextField("Filter apps", text: $searchText)
                        .textFieldStyle(.roundedBorder)
                    Button {
                        Task { await vm.loadInstalledDeviceApps() }
                    } label: {
                        Label("Reload", systemImage: "arrow.clockwise")
                    }
                    .disabled(vm.isLoadingDeviceApps)
                }

                QLSettingsSection("Installed on device") {
                    if vm.isLoadingDeviceApps {
                        ProgressView("Loading apps from device…")
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 36)
                    } else if filteredDeviceApps.isEmpty {
                        VStack(spacing: QLSpacing.sm) {
                            Image(systemName: "iphone.gen3")
                                .font(.system(size: 28, weight: .regular))
                                .foregroundStyle(.secondary)
                            Text("No user apps found")
                                .font(.system(size: 14, weight: .medium))
                            Text("Connect and unlock your iPhone or iPad, then click Reload")
                                .font(.caption)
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
                            .padding(.horizontal, QLSpacing.lg)
                            .padding(.vertical, 10)
                        }
                    }
                }
            }
            .padding(QLSpacing.xl)
        }
    }

    private var pairingTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: QLSpacing.lg) {
                QLSettingsSection("Pairing file (.mobiledevicepairing)") {
                    QLSettingsRow("Target device", subtitle: currentDeviceLabel) {
                        QLStatusDot(active: vm.hasConnectedIOSDevice, size: 8)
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
                        .disabled(vm.selectedDeviceUDID == nil)
                    }
                }
            }
            .padding(QLSpacing.xl)
        }
    }
}
