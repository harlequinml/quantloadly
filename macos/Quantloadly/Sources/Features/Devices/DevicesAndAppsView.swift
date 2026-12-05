import SwiftUI

public struct DevicesAndAppsView: View {
    @Environment(\.colorScheme) var colorScheme
    @Environment(\.dismiss) private var dismiss
    @Bindable var vm: AppViewModel
    public let isEmbedded: Bool
    @State private var selectedTab: Int = 0
    @State var searchText: String = ""

    public init(vm: AppViewModel, isEmbedded: Bool = true) {
        self.vm = vm
        self.isEmbedded = isEmbedded
    }

    var selectedDevice: DeviceSummaryDTO? {
        vm.devices.first(where: { $0.udid == vm.selectedDeviceUDID })
    }

    var isSelectedIOS: Bool {
        guard let dev = selectedDevice else { return false }
        return dev.connection != "local_mac"
    }

    var currentDeviceLabel: String {
        if let dev = selectedDevice {
            return "\(dev.name) · \(QLFormat.connectionLabel(dev.connection))"
        }
        if let name = vm.connectedIOSDeviceName {
            return "\(name) · Connected"
        }
        return "No iPhone connected"
    }

    var filteredDeviceApps: [InstalledAppDTO] {
        if searchText.isEmpty { return vm.installedDeviceApps }
        return vm.installedDeviceApps.filter {
            $0.name.localizedCaseInsensitiveContains(searchText)
                || $0.bundleId.localizedCaseInsensitiveContains(searchText)
        }
    }

    public var body: some View {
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
        .safeAreaInset(edge: .top, spacing: 0) {
            topControlsBar
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if !isEmbedded {
                VStack(spacing: 0) {
                    Divider()
                    standaloneFooter
                }
                .background(.bar)
            }
        }
        .frame(
            minWidth: isEmbedded ? nil : 640,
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

    private var topControlsBar: some View {
        VStack(spacing: 0) {
            if !isEmbedded {
                standaloneHeader
                Divider()
            }
            HStack {
                Spacer()
                Picker("", selection: $selectedTab) {
                    Text("Auto-Refresh (\(vm.managedApps.count))").tag(0)
                    Text("Installed").tag(1)
                    Text("Pairing").tag(2)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                Spacer()
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.sm)
        }
    }

    private var standaloneHeader: some View {
        HStack {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Apps & devices")
                    .font(.system(size: 16, weight: .semibold))
                HStack(spacing: QLSpacing.sm) {
                    QLStatusDot(active: vm.hasConnectedIOSDevice, size: 7)
                    Text(currentDeviceLabel)
                        .font(.system(size: 11.5))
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
            QLSettingsContainer {
                if let error = vm.deviceDiscoveryError {
                    QLInlineNotice(
                        icon: .alert,
                        tone: .danger,
                        message: vm.redactDiagnostic(error),
                        onDismiss: { vm.deviceDiscoveryError = nil }
                    )
                }

                if vm.recoveryJobId != nil || vm.canCheckInstallation {
                    recoveryNoticeBanner
                }

                QLSettingsSection("Managed apps") {
                    managedAppsHeaderTrailing
                } content: {
                    managedAppsListContent
                }
            }
        }
        .qlTopProgressiveBlur()
    }

    private var recoveryNoticeBanner: some View {
        let message = vm.recoveryJobId != nil
            ? "Connection to the active daemon job was interrupted."
            : "Verify whether the app finished installing on your device."
        return QLInlineNotice(icon: .refresh, tone: .warning, message: message) {
            HStack(spacing: QLSpacing.sm) {
                if vm.recoveryJobId != nil {
                    Button("Reconnect to job", action: vm.reconnectToJob)
                        .controlSize(.small)
                }
                if vm.canCheckInstallation {
                    Button("Check installation") {
                        Task { await vm.verifyInstallationOnDevice() }
                    }
                    .controlSize(.small)
                }
            }
        }
    }

    private var managedAppsHeaderTrailing: some View {
        HStack(spacing: QLSpacing.sm) {
            if !vm.hasConnectedIOSDevice && !vm.managedApps.isEmpty {
                QLSpecBadge("Waiting for iPhone")
            } else if let mins = vm.settings.refreshIntervalMinutes, vm.settings.autoRefreshEnabled {
                QLSpecBadge("Every \(mins) min")
            } else if let checked = vm.lastDeviceCheck {
                Text("Checked \(checked.formatted(date: .omitted, time: .shortened))")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
            Button("Refresh All") {
                Task { await vm.triggerRefreshNow(force: true) }
            }
            .controlSize(.small)
            .disabled(
                !vm.hasConnectedIOSDevice
                    || vm.activeJobId != nil
                    || vm.managedApps.isEmpty
            )
        }
    }

    @ViewBuilder
    private var managedAppsListContent: some View {
        if vm.managedApps.isEmpty {
            VStack(spacing: QLSpacing.sm) {
                QLIconView(.refresh, size: 26)
                    .foregroundStyle(.secondary)
                Text("No managed apps")
                    .font(.system(size: 14, weight: .medium))
                Text("Apps installed with Auto-Refresh appear here with 7-day signing countdowns")
                    .font(.system(size: 12))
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

    private func managedAppRow(_ app: ManagedAppDTO) -> some View {
        HStack(spacing: QLSpacing.md) {
            appIconView(for: app)
            managedAppSummary(app)
            Spacer(minLength: QLSpacing.md)
            managedAppTrailing(app)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, QLSpacing.md)
    }

    private func managedAppSummary(_ app: ManagedAppDTO) -> some View {
        let connected = vm.isDeviceConnected(app.deviceUdid)
        return VStack(alignment: .leading, spacing: QLSpacing.xs) {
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
                    .font(.system(size: 11))
                    .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                    .lineLimit(1)
            }
        }
    }

    private func managedAppTrailing(_ app: ManagedAppDTO) -> some View {
        let expiry = QLFormat.expiryInfo(for: app.profileExpiresAt)
        let expiryColor: Color = expiry.tone == .neutral
            ? .primary
            : QLPalette.toneColor(expiry.tone, for: colorScheme)

        return HStack(spacing: QLSpacing.md) {
            VStack(alignment: .trailing, spacing: 2) {
                Text(expiry.text)
                    .font(.system(size: 12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(expiryColor)
                if let refreshed = app.lastRefreshedAt, let local = QLFormat.formattedLocalRefresh(refreshed) {
                    Text("Renewed \(local)")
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
                QLIconView(.trash, size: 13)
                    .foregroundStyle(.secondary)
                    .padding(4)
            }
            .buttonStyle(.borderless)
            .help("Remove from Auto-Refresh")
        }
    }

    private func appIconView(for app: ManagedAppDTO) -> some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        return Group {
            if let icon = vm.iconForApp(bundleId: app.originalBundleId ?? app.signedBundleId) {
                Image(nsImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFill()
                    .frame(width: 36, height: 36)
                    .clipShape(shape)
                    .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
            } else {
                ZStack {
                    shape
                        .fill(QLPalette.raisedSurface(for: colorScheme))
                        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                    QLIconView(.package, size: 16)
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
        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
    }
}
