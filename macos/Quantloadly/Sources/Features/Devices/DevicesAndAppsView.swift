import AppKit
import SwiftUI

public struct DevicesAndAppsView: View {
    @Environment(\.colorScheme) var colorScheme
    @Environment(\.dismiss) private var dismiss
    @Bindable var vm: AppViewModel
    public let isEmbedded: Bool
    @State private var selectedTab: Int = 0
    @State private var removal: ManagedAppDTO?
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
            let name = vm.redactDeviceName(dev.name, productType: dev.productType, connection: dev.connection)
            return "\(name) · \(QLFormat.connectionLabel(dev.connection))"
        }
        if let iosDev = vm.devices.first(where: { $0.connection != "local_mac" }) {
            let name = vm.redactDeviceName(iosDev.name, productType: iosDev.productType, connection: iosDev.connection)
            return "\(name) · Connected"
        }
        return "No iPhone or iPad connected"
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
            } else if selectedTab == 3 {
                historyTab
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
                    QLHairline()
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
        .onChange(of: vm.selectedDeviceUDID) { _, _ in
            vm.installedDeviceApps = []
            if selectedTab == 1 { Task { await vm.loadInstalledDeviceApps() } }
        }
        .alert("Remove saved IPA and modifications?", isPresented: Binding(
            get: { removal != nil }, set: { if !$0 { removal = nil } }
        ), presenting: removal) { app in
            Button("Remove", role: .destructive) { Task { await vm.removeManagedApp(id: app.id) } }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("This may be the only saved copy. The installed app and its Bundle ID will be kept.")
        }
        .onChange(of: selectedTab) { _, tab in
            if tab == 1 {
                Task { await vm.loadInstalledDeviceApps() }
            }
        }
    }

    @ViewBuilder
    private var topControlsBar: some View {
        if isEmbedded {
            topControlsContent
        } else {
            topControlsContent
                .background(.bar)
        }
    }

    private var topControlsContent: some View {
        VStack(spacing: 0) {
            if !isEmbedded {
                standaloneHeader
                QLHairline()
            }
            HStack {
                Spacer()
                Picker("Section", selection: $selectedTab) {
                    Text("Auto-Refresh (\(vm.managedApps.count))")
                        .monospacedDigit()
                        .tag(0)
                    Text("Installed").tag(1)
                    Text("Pairing").tag(2)
                    Text("History").tag(3)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                Spacer()
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.sm)
            if !isEmbedded {
                QLHairline()
            }
        }
    }

    private var standaloneHeader: some View {
        HStack {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Apps & Devices")
                    .font(QLType.sheetTitle)
                HStack(spacing: QLSpacing.sm) {
                    QLStatusDot(active: vm.hasConnectedIOSDevice)
                    Text(currentDeviceLabel)
                        .font(QLType.caption)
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
                .buttonStyle(.qlPrimary)
        }
        .padding(.horizontal, QLSpacing.xl)
        .padding(.vertical, QLSpacing.md)
    }

    private var historyTab: some View {
        ScrollView {
            QLSettingsContainer {
                QLSettingsSection("Installation history") {
                    if vm.history.isEmpty { Text("No installations recorded").padding() }
                    ForEach(vm.history) { item in
                        QLSettingsRow(vm.redactDiagnostic(item.message), subtitle: QLFormat.formattedLocalRefresh(item.ts)) {
                            Text(LocalizedStringKey(item.outcome)).font(QLType.caption)
                        }
                    }
                }
            }
        }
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
                    QLRecoveryNoticeBar(vm: vm)
                }

                if !vm.managedApps.isEmpty {
                    let bytes = vm.managedApps.reduce(Int64.zero) { $0 + ($1.cacheBytes ?? 0) }
                    Text("Saved files: \(ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file))")
                        .font(QLType.caption).foregroundStyle(.secondary)
                }
                QLSettingsSection("Managed apps") {
                    managedAppsHeaderTrailing
                } content: {
                    managedAppsListContent
                }
            }
        }
        .qlTopProgressiveBlur(height: 120)
    }

    private var managedAppsHeaderTrailing: some View {
        HStack(spacing: QLSpacing.sm) {
            if !vm.hasConnectedIOSDevice && !vm.managedApps.isEmpty {
                HStack(spacing: QLSpacing.xs) {
                    QLStatusDot(active: false)
                    Text("Waiting for iPhone or iPad")
                        .font(QLType.meta)
                        .foregroundStyle(.secondary)
                }
            } else if let mins = vm.settings.refreshIntervalMinutes, vm.settings.autoRefreshEnabled {
                Text("Every \(mins) min")
                    .font(QLType.meta)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            } else if let checked = vm.lastDeviceCheck {
                Text("Checked \(checked.formatted(date: .omitted, time: .shortened))")
                    .font(QLType.meta)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
            Button("Refresh all") {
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
                QLEmptyIconWell(.refresh)
                Text("No managed apps")
                    .font(QLType.bodyMedium)
                Text("Apps installed with Auto-Refresh appear here with their signing deadlines")
                    .font(QLType.caption)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 40)
            .padding(.horizontal, QLSpacing.lg)
        } else {
            ForEach(Array(vm.managedApps.enumerated()), id: \.element.id) { idx, app in
                if idx > 0 { QLSettingsDivider() }
                managedAppRow(app)
            }
        }
    }

    private func managedAppRow(_ app: ManagedAppDTO) -> some View {
        HoverRow {
            HStack(spacing: QLSpacing.md) {
                appIconView(for: app)
                managedAppSummary(app)
                Spacer(minLength: QLSpacing.md)
                managedAppTrailing(app)
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.md)
        }
        .contextMenu {
            Button("Copy Bundle ID") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(app.signedBundleId, forType: .string)
            }
        }
    }

    private func managedAppSummary(_ app: ManagedAppDTO) -> some View {
        let connected = vm.isDeviceConnected(app.deviceUdid)
        let device = vm.devices.first(where: { $0.udid == app.deviceUdid })
        let devLabel = vm.redactDeviceName(
            vm.deviceDisplayName(for: app.deviceUdid),
            productType: device?.productType,
            connection: device?.connection
        )
        return VStack(alignment: .leading, spacing: QLSpacing.xs) {
            HStack(spacing: QLSpacing.sm) {
                Text(app.appName)
                    .font(QLType.bodyMedium)
                    .lineLimit(1)
                HStack(spacing: QLSpacing.xs) {
                    QLStatusDot(active: connected)
                    Text(devLabel)
                        .font(QLType.meta)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            Text("\(app.signedBundleId) · \(vm.redact(app.appleId))")
                .font(QLType.mono)
                .foregroundStyle(.secondary)
                .lineLimit(1)
            if let date = app.nextRefresh.flatMap(QLFormat.parseISO8601) {
                Text("Next check: \(date.formatted(date: .abbreviated, time: .shortened))")
                    .font(QLType.caption).foregroundStyle(.secondary)
            }
            appActions(app, connected: connected)
            if let err = app.lastError, !err.isEmpty {
                Text(vm.redactDiagnostic(err))
                    .font(QLType.caption)
                    .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
                    .help(vm.redactDiagnostic(err))
            }
        }
    }

    private func appActions(_ app: ManagedAppDTO, connected: Bool) -> some View {
        HStack {
            if app.status == "needs_reauth" {
                Button("Sign in again") { vm.reauthenticate = app.appleId }
            } else if app.status == "active" && app.autoRefresh {
                Button("Refresh") { Task { await vm.triggerRefreshNow(force: true, appId: app.id) } }
                    .disabled(!connected || vm.isJobBusy)
            }
            Button("Replace IPA…") { vm.replaceSource(app) }.disabled(vm.isJobBusy || !connected)
            if let bytes = app.cacheBytes {
                Text(ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file))
                    .font(QLType.caption).foregroundStyle(.secondary)
            }
        }
        .controlSize(.small)
    }

    private func managedAppTrailing(_ app: ManagedAppDTO) -> some View {
        let expiry = QLFormat.expiryInfo(for: app.expiry)
        let expiryColor: Color = expiry.tone == .neutral
            ? .primary
            : QLPalette.toneColor(expiry.tone, for: colorScheme)

        return HStack(spacing: QLSpacing.md) {
            VStack(alignment: .trailing, spacing: QLSpacing.xs) {
                Text(expiry.text)
                    .font(QLType.captionMedium)
                    .monospacedDigit()
                    .foregroundStyle(expiryColor)
                QLLifespanBar(
                    fraction: QLFormat.expiryFraction(for: app.expiry, from: app.lastRefreshedAt),
                    tone: expiry.tone
                )
                if let refreshed = app.lastRefreshedAt, let local = QLFormat.formattedLocalRefresh(refreshed) {
                    Text("Renewed \(local)")
                        .font(QLType.mono)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                } else {
                    Text(app.status.capitalized)
                        .font(QLType.mono)
                        .foregroundStyle(.secondary)
                }
            }

            Toggle("Enable Auto-Refresh for \(app.appName)", isOn: Binding(
                get: { app.autoRefresh },
                set: { enabled in
                    Task { await vm.toggleManagedAppAutoRefresh(id: app.id, enabled: enabled) }
                }
            ))
            .toggleStyle(.switch)
            .labelsHidden()
            .disabled(["replaced", "pending"].contains(app.status) || vm.isJobBusy)
            .help("Enable Auto-Refresh for \(app.appName)")

            QLIconButton(icon: .trash, isDestructive: true, help: "Remove from Auto-Refresh") {
                removal = app
            }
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
                    QLIconView(.package, size: QLIconSize.regular)
                        .foregroundStyle(.secondary)
                }
                .frame(width: 36, height: 36)
            }
        }
    }

    struct HoverRow<Content: View>: View {
        @Environment(\.colorScheme) private var colorScheme
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        @State private var isHovered = false
        let content: Content

        init(@ViewBuilder content: () -> Content) {
            self.content = content()
        }

        var body: some View {
            content
                .background(isHovered ? QLPalette.hoverSurface(for: colorScheme) : Color.clear)
                .contentShape(Rectangle())
                .onHover { isHovered = $0 }
                .animation(reduceMotion ? nil : QLMotion.quick, value: isHovered)
        }
    }
}
