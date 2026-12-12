import AppKit
import SwiftUI
import UniformTypeIdentifiers

enum SidebarPane: String, CaseIterable, Identifiable, Hashable {
    case sideload, devices, settings, console
    var id: String { rawValue }
    var title: String {
        switch self {
        case .sideload: return String(localized: "Sideload")
        case .devices: return String(localized: "Apps & Devices")
        case .settings: return String(localized: "Settings")
        case .console: return String(localized: "Console")
        }
    }
    var icon: QLIcon {
        switch self {
        case .sideload: return .sideload
        case .devices: return .devices
        case .settings: return .settings
        case .console: return .console
        }
    }
}

public struct MainView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Bindable var vm: AppViewModel
    @State private var selectedPane: SidebarPane = .sideload
    @State private var lastNonConsolePane: SidebarPane = .sideload
    @State private var showAddAccountSheet = false
    @State private var isDropTargeted = false

    private static let pipelineStages = [
        "unpacking", "patching", "authenticating", "provisioning", "signing", "uploading", "installing"
    ]

    public init(vm: AppViewModel) { self.vm = vm }

    private var selectedDevice: DeviceSummaryDTO? { vm.devices.first { $0.udid == vm.selectedDeviceUDID } }

    public var body: some View {
        Group {
            if #available(macOS 26.0, *) {
                GeometryReader { content in
                    // Size the split view to the content area below the floating window toolbar.
                    splitView.frame(width: content.size.width, height: content.size.height, alignment: .topLeading)
                }
            } else {
                splitView
            }
        }
        .frame(minWidth: 780, idealWidth: 880, minHeight: 540, idealHeight: 620)
    }

    private var splitView: some View {
        NavigationSplitView {
            sidebarContent
                .navigationSplitViewColumnWidth(min: 196, ideal: 212, max: 236)
        } detail: {
            detailContent
                .navigationTitle(selectedPane.title)
        }
        .navigationSplitViewStyle(.balanced)
        .toolbar { mainToolbar }
        .toolbarBackground(.visible, for: .windowToolbar)
        .background { paneShortcutButtons }
        .onChange(of: selectedPane) { _, newPane in
            if newPane != .console { lastNonConsolePane = newPane }
        }
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { handleDrop($0) }
        .overlay { if isDropTargeted { windowDropOverlay } }
        .animation(reduceMotion ? nil : QLMotion.quick, value: isDropTargeted)
        .sheet(isPresented: $showAddAccountSheet) {
            AccountAuthSheet(vm: vm) { showAddAccountSheet = false }
        }
        .task {
            await vm.bootstrap()
            if vm.settingsLoaded && vm.settings.autoRefreshEnabled {
                DaemonLauncher.startForAutoRefresh()
            }
            if !Task.isCancelled { vm.watchConnectedDevices() }
        }
        .onDisappear { vm.stopWatchingDevices() }
        .onChange(of: vm.navigateToInstall) { _, show in
            if show { selectedPane = .sideload; vm.navigateToInstall = false }
        }
        .onChange(of: vm.reauthenticate) { _, value in
            if value != nil { showAddAccountSheet = true }
        }
    }

    private var paneShortcutButtons: some View {
        ZStack {
            Button("") { selectedPane = .sideload }.keyboardShortcut("1", modifiers: .command)
            Button("") { selectedPane = .devices }.keyboardShortcut("2", modifiers: .command)
            Button("") { selectedPane = .settings }.keyboardShortcut("3", modifiers: .command)
            Button("") { selectedPane = .console }.keyboardShortcut("4", modifiers: .command)
        }
        .opacity(0).allowsHitTesting(false).accessibilityHidden(true)
    }

    @ViewBuilder
    private var sidebarDeviceText: some View {
        if let dev = selectedDevice, dev.connection != "local_mac" {
            let name = vm.redactDeviceName(dev.name, productType: dev.productType, connection: dev.connection)
            deviceStatusText(name, suffix: QLFormat.connectionLabel(dev.connection))
        } else if let iosDev = vm.devices.first(where: { $0.connection != "local_mac" }) {
            let name = vm.redactDeviceName(iosDev.name, productType: iosDev.productType, connection: iosDev.connection)
            deviceStatusText(name, suffix: "Connected")
        } else {
            Text("No device connected").lineLimit(1)
        }
    }

    private func deviceStatusText(_ name: String, suffix: String) -> some View {
        HStack(spacing: QLSpacing.xs) {
            Text(name).lineLimit(1).truncationMode(.middle)
            Text("· \(suffix)").lineLimit(1).layoutPriority(1)
        }
    }

    private var sidebarContent: some View {
        List(SidebarPane.allCases, selection: $selectedPane) { pane in
            HStack(spacing: QLSpacing.sm) {
                QLSidebarIcon(icon: pane.icon, isSelected: selectedPane == pane)
                Text(pane.title)
                    .font(QLType.body)
                Spacer()
                if pane == .devices && !vm.managedApps.isEmpty {
                    Text("\(vm.managedApps.count)")
                        .font(QLType.mono)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                } else if pane == .console && vm.activeJobId != nil {
                    QLStatusDot(active: true)
                }
            }
            .padding(.vertical, 2)
            .tag(pane)
        }
        .listStyle(.sidebar)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            sidebarStatusFooter
        }
    }

    private var sidebarStatusFooter: some View {
        VStack(spacing: 0) {
            QLHairline()
            HStack(spacing: QLSpacing.sm) {
                QLStatusDot(active: vm.hasConnectedIOSDevice)
                sidebarDeviceText
                    .font(QLType.meta)
                    .foregroundStyle(.secondary)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.md)
        }
    }

    private var detailContent: some View {
        selectedDetailPane
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .safeAreaInset(edge: .top, spacing: 0) { globalNoticeStrip }
            .safeAreaInset(edge: .bottom, spacing: 0) { bottomDetailBar }
    }

    private var selectedDetailPane: some View {
        Group {
            switch selectedPane {
            case .sideload:
                SideloadPaneView(
                    vm: vm,
                    isDropTargeted: isDropTargeted,
                    onShowAddAccount: { showAddAccountSheet = true },
                    onOpenSettings: { selectedPane = .settings }
                )
            case .devices:
                DevicesAndAppsView(vm: vm, isEmbedded: true)
            case .settings:
                SettingsView(vm: vm, isEmbedded: true)
            case .console:
                LogConsoleView(vm: vm, isFullPane: true)
            }
        }
    }

    @ViewBuilder
    private var bottomDetailBar: some View {
        let showConsole = selectedPane == .sideload && vm.showLogConsole
        let showAction = selectedPane == .sideload || vm.activeJobId != nil
        if showConsole || showAction {
            VStack(spacing: 0) {
                if showConsole {
                    QLHairline()
                    LogConsoleView(vm: vm, isFullPane: false)
                        .frame(height: 176)
                }
                if showAction {
                    QLHairline()
                    actionBar
                        .padding(.horizontal, QLSpacing.xl)
                        .padding(.vertical, QLSpacing.md)
                }
            }
            .background(.bar)
        }
    }

    @ViewBuilder
    private var globalNoticeStrip: some View {
        let activeError: String? = vm.errorBanner ?? (selectedPane == .sideload ? vm.deviceDiscoveryError : nil)
        let hasRecovery = selectedPane != .devices && (vm.recoveryJobId != nil || vm.canCheckInstallation)

        if activeError != nil || hasRecovery || vm.recoveredJobResult != nil || vm.failedJob != nil {
            VStack(spacing: 0) {
                VStack(spacing: QLSpacing.sm) {
                    if let err = activeError {
                        errorNoticeBar(err)
                    }
                    if let job = vm.failedJob {
                        errorNoticeBar(job.message, job: job)
                    }
                    if let result = vm.recoveredJobResult {
                        QLInlineNotice(
                            icon: .console,
                            title: result.hasPrefix("Refreshed ") ? String(localized: "Auto-Refresh") : String(localized: "Previous job"),
                            message: vm.redactDiagnostic(result),
                            onDismiss: { vm.recoveredJobResult = nil }
                        )
                    }
                    if hasRecovery {
                        QLRecoveryNoticeBar(vm: vm, checkLabel: "Check installation on device") {
                            selectedPane = .devices
                        }
                    }
                }
                .frame(maxWidth: 700)
                .padding(.horizontal, QLSpacing.xl)
                .padding(.top, QLSpacing.md)
                .padding(.bottom, QLSpacing.sm)
                .frame(maxWidth: .infinity)

                QLHairline()
            }
            .background(.bar)
        }
    }

    private func errorNoticeBar(_ err: String, job: JobProgressNotification? = nil) -> some View {
        let redacted = vm.redactDiagnostic(err)
        let certificateUnavailable = job?.errorCode == "APPLE_DEVELOPMENT_CERTIFICATE_UNAVAILABLE"
        return QLInlineNotice(
            icon: .alert,
            tone: .danger,
            title: certificateUnavailable ? "Apple Development certificate unavailable" : (job == nil ? nil : "Job failed"),
            message: redacted,
            messageLineLimit: 5,
            onDismiss: {
                if job != nil {
                    vm.dismissFailedJob()
                } else if vm.errorBanner != nil {
                    vm.errorBanner = nil
                } else {
                    vm.deviceDiscoveryError = nil
                }
            },
            trailing: {
                VStack {
                    if certificateUnavailable {
                        Button("Settings") { selectedPane = .settings }
                    }
                    Button("Copy") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(redacted, forType: .string)
                    }
                }
                .controlSize(.small)
            }
        )
    }

    @ToolbarContentBuilder
    private var mainToolbar: some ToolbarContent {
        ToolbarItemGroup {
            Button {
                Task { await vm.refreshAll() }
            } label: {
                QLIconView(.refresh, size: QLIconSize.regular)
            }
            .accessibilityLabel("Refresh devices")
            .keyboardShortcut("r", modifiers: .command)
            .help("Rescan connected devices (⌘R)")

            Button {
                withAnimation(reduceMotion ? nil : QLMotion.quick) {
                    if selectedPane == .sideload {
                        vm.showLogConsole.toggle()
                    } else if selectedPane == .console {
                        selectedPane = lastNonConsolePane
                    } else {
                        selectedPane = .console
                    }
                }
            } label: {
                let consoleActive = (vm.showLogConsole && selectedPane == .sideload) || selectedPane == .console
                QLToolbarToggleLabel(icon: .console, isActive: consoleActive)
            }
            .accessibilityLabel("Console")
            .keyboardShortcut("l", modifiers: .command)
            .help("Toggle Console (⌘L)")

            Button {
                vm.isPrivacyMode.toggle()
                Task { await vm.saveSettings() }
            } label: {
                QLToolbarToggleLabel(
                    icon: vm.isPrivacyMode ? .eyeOff : .eye,
                    isActive: vm.isPrivacyMode
                )
            }
            .accessibilityLabel("Hide sensitive data")
            .help("Mask Apple IDs, UDIDs, and personal paths")
        }
    }

    private var actionBar: some View {
        HStack(spacing: QLSpacing.md) {
            Text(readinessSummary)
                .font(QLType.caption)
                .foregroundStyle(.secondary)
                .lineLimit(1)

            Spacer()

            if vm.activeJobId != nil {
                QLPipelineStrip(
                    stages: Self.pipelineStages,
                    stage: vm.progressStage,
                    percent: vm.progressPercent,
                    onCancel: { Task { await vm.cancelActiveJob() } }
                )
            } else {
                Button(vm.signingMode == .exportIpa ? String(localized: "Export IPA") : vm.installButtonTitle) {
                    Task { await vm.startJob() }
                }
                .buttonStyle(.qlPrimary)
                .keyboardShortcut(.return, modifiers: .command)
                .disabled(
                    vm.selectedIPAPath == nil
                        || vm.preflight == nil
                        || vm.blockingIssue != nil
                        || vm.isJobBusy
                        || (vm.signingMode != .exportIpa && vm.selectedDeviceUDID == nil)
                )
            }
        }
    }

    private var readinessSummary: String {
        if vm.recoveryJobId != nil {
            return vm.progressMessage.isEmpty ? "Waiting for job status" : vm.redactDiagnostic(vm.progressMessage)
        }
        if vm.activeJobId != nil {
            return vm.progressMessage.isEmpty ? "Working…" : vm.redactDiagnostic(vm.progressMessage)
        }
        if vm.selectedIPAPath == nil {
            return String(localized: "Select an .ipa package to begin")
        }
        if let issue = vm.blockingIssue { return vm.redactDiagnostic(issue) }
        if vm.signingMode == .exportIpa {
            return vm.signingSummary
        }
        if let dev = selectedDevice {
            let name = vm.redactDeviceName(dev.name, productType: dev.productType, connection: dev.connection)
            return "\(vm.signingSummary) · \(name)"
        }
        return String(localized: "Connect an iPhone or iPad to install")
    }

    private var windowDropOverlay: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.panel, style: .continuous)
        let badgeShape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        let accent = QLPalette.accent(for: colorScheme)
        return ZStack {
            shape
                .fill(accent.opacity(colorScheme == .dark ? 0.08 : 0.06))
                .overlay(shape.strokeBorder(accent.opacity(0.65), lineWidth: 1.5))
                .padding(QLSpacing.sm)
            HStack(spacing: QLSpacing.sm) {
                QLIconView(.uploadDrop, size: QLIconSize.regular)
                Text("Drop .ipa to inspect").font(QLType.bodyMedium)
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.sm)
            .background(.regularMaterial, in: badgeShape)
            .overlay(badgeShape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
        }
        .allowsHitTesting(false)
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        guard let first = providers.first else { return false }
        _ = first.loadObject(ofClass: URL.self) { url, _ in
            guard let url else { return }
            Task { @MainActor in
                selectedPane = .sideload
                await vm.inspectIPA(url: url)
            }
        }
        return true
    }
}
