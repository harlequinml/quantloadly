import AppKit
import SwiftUI

public struct MainView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Bindable var vm: AppViewModel
    @State private var selectedPane: SidebarPane = .sideload
    @State private var lastNonConsolePane: SidebarPane = .sideload
    @State private var showAddAccountSheet = false
    @State private var isDropTargeted = false

    public init(vm: AppViewModel) { self.vm = vm }

    private var selectedDevice: DeviceSummaryDTO? { vm.devices.first { $0.udid == vm.selectedDeviceUDID } }

    public var body: some View {
        Group {
            if #available(macOS 26.0, *) {
                GeometryReader { area in
                    splitView.frame(width: area.size.width, height: area.size.height, alignment: .topLeading)
                }
            } else {
                splitView
            }
        }
        .frame(minWidth: 780, idealWidth: 960, minHeight: 540, idealHeight: 680)
    }

    private var splitView: some View {
        NavigationSplitView {
            sidebarContent
                .navigationSplitViewColumnWidth(min: 186, ideal: 214, max: 250)
        } detail: {
            detailContent
                .navigationTitle(selectedPane.title)
        }
        .navigationSplitViewStyle(.balanced)
        .toolbar { mainToolbar }
        .focusedSceneValue(\.workspaceCommands, WorkspaceCommands(
            select: { selectedPane = $0 },
            open: { choosePackage() },
            refresh: { Task { await vm.refreshAll() } },
            toggleConsole: toggleConsole,
            privacy: Binding(get: { vm.isPrivacyMode }, set: { _ in togglePrivacy() })
        ))
        .onChange(of: selectedPane) { _, newPane in
            if newPane != .console { lastNonConsolePane = newPane }
        }
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { handleDrop($0) }
        .overlay { if isDropTargeted { windowDropOverlay } }
        .animation(reduceMotion ? nil : QLMotion.quick, value: isDropTargeted)
        .sheet(isPresented: $showAddAccountSheet) {
            AccountAuthSheet(vm: vm) { showAddAccountSheet = false }
        }
        .sheet(isPresented: $vm.showCertificateManagerSheet) {
            CertificateManagementSheet(vm: vm)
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

    private func choosePackage() {
        guard let url = IPAChooser.open() else { return }
        selectedPane = .sideload
        Task { await vm.inspectIPA(url: url) }
    }

    @ViewBuilder
    private var sidebarDeviceText: some View {
        if let dev = selectedDevice, dev.connection != "local_mac" {
            let name = vm.redactDeviceName(dev.name, productType: dev.productType, connection: dev.connection)
            deviceStatusText(name, suffix: QLFormat.connectionLabel(dev.connection))
        } else if let iosDev = vm.devices.first(where: { $0.connection != "local_mac" }) {
            let name = vm.redactDeviceName(iosDev.name, productType: iosDev.productType, connection: iosDev.connection)
            deviceStatusText(name, suffix: QLFormat.connectionLabel(iosDev.connection))
        } else {
            Text("No device connected").lineLimit(2).fixedSize(horizontal: false, vertical: true)
        }
    }

    private func deviceStatusText(_ name: String, suffix: String) -> some View {
        HStack(spacing: QLSpacing.xs) {
            Text(name).lineLimit(1).truncationMode(.middle)
            Text("· \(suffix)").lineLimit(1).layoutPriority(1)
        }
    }

    private var sidebarContent: some View {
        List(selection: $selectedPane) {
            Section("Workspace") {
                sidebarItem(.sideload)
                sidebarItem(.devices)
            }
            Section("Tools") {
                sidebarItem(.settings)
                sidebarItem(.console)
            }
        }
        .listStyle(.sidebar)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            sidebarStatusFooter
        }
    }

    private func sidebarItem(_ pane: SidebarPane) -> some View {
        Label {
            Text(pane.title).lineLimit(2)
        } icon: {
            Image(systemName: pane.icon.symbol)
        }
        .badge(pane == .devices ? vm.managedApps.count : 0)
        .padding(.vertical, 3)
        .tag(pane)
    }

    private var sidebarStatusFooter: some View {
        HStack(spacing: QLSpacing.sm) {
            Image(systemName: vm.hasConnectedIOSDevice ? "iphone.gen3" : "cable.connector")
                .foregroundStyle(vm.hasConnectedIOSDevice ? QLPalette.toneColor(.positive, for: colorScheme) : Color.secondary)
                .font(.title3)
                .accessibilityHidden(true)
            sidebarDeviceText.font(.callout).foregroundStyle(.secondary)
            Spacer(minLength: 0)
        }
        .padding(QLSpacing.md)
        .background(QLPalette.raisedSurface(for: colorScheme), in: RoundedRectangle(cornerRadius: 12))
        .padding(QLSpacing.sm)
    }

    private var detailContent: some View {
        selectedDetailPane
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(nsColor: .windowBackgroundColor))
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
                    onChoosePackage: choosePackage,
                    onOpenSettings: { selectedPane = .settings }
                )
            case .devices:
                DevicesAndAppsView(vm: vm, isEmbedded: true, onChoosePackage: choosePackage)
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
        let showAction = (selectedPane == .sideload && vm.selectedIPAPath != nil) || vm.isJobBusy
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
                        errorNoticeBar(QLErrorText.describe(code: job.errorCode, detail: job.message), job: job)
                    }
                    if let result = vm.recoveredJobResult {
                        QLInlineNotice(
                            icon: .console,
                            title: vm.recoveredJobIsRefresh ? String(localized: "Auto-Refresh") : String(localized: "Previous job"),
                            message: vm.redactDiagnostic(result),
                            onDismiss: { vm.recoveredJobResult = nil }
                        )
                    }
                    if hasRecovery {
                        QLRecoveryNoticeBar(vm: vm, checkLabel: String(localized: "Check installation on device")) {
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
            title: certificateUnavailable
                ? String(localized: "Apple Development certificate unavailable")
                : (job == nil ? nil : String(localized: "Job failed")),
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
                        if vm.selectedAppleId != nil {
                            Button("Manage Certificates") { vm.openCertificateManager() }
                        }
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

    private func toggleConsole() {
        withAnimation(reduceMotion ? nil : QLMotion.quick) {
            if selectedPane == .sideload {
                vm.showLogConsole.toggle()
            } else if selectedPane == .console {
                selectedPane = lastNonConsolePane
            } else {
                selectedPane = .console
            }
        }
    }

    private func togglePrivacy() {
        vm.isPrivacyMode.toggle()
        Task { await vm.saveSettings() }
    }

    @ToolbarContentBuilder
    private var mainToolbar: some ToolbarContent {
        ToolbarItemGroup {
            Button("Refresh devices", systemImage: "arrow.clockwise") {
                Task { await vm.refreshAll() }
            }
            .help("Rescan connected devices (⌘R)")
            Toggle(isOn: Binding(
                get: { (vm.showLogConsole && selectedPane == .sideload) || selectedPane == .console },
                set: { _ in toggleConsole() }
            )) {
                Label("Console", systemImage: "terminal")
            }
            .toggleStyle(.button)
            .help("Toggle Console (⌘L)")
            Toggle(isOn: Binding(get: { vm.isPrivacyMode }, set: { _ in togglePrivacy() })) {
                Label("Hide sensitive data", systemImage: vm.isPrivacyMode ? "eye.slash" : "eye")
            }
            .toggleStyle(.button)
            .help("Mask Apple IDs, UDIDs, and personal paths")
        }
    }

    private var actionBar: some View {
        HStack(spacing: QLSpacing.md) {
            Text(readinessSummary)
                .font(QLType.caption)
                .foregroundStyle(.secondary)
                .lineLimit(3)
                .help(readinessSummary)

            Spacer()

            if vm.activeJobId != nil {
                QLPipelineStrip(
                    stages: pipelineStages,
                    stage: vm.progressStage,
                    percent: vm.progressPercent,
                    onCancel: { Task { await vm.cancelActiveJob() } }
                )
            } else {
                Button(vm.signingMode == .exportIpa ? String(localized: "Export IPA") : vm.installButtonTitle) {
                    Task { await vm.startJob() }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .fixedSize()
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
            return vm.progressMessage.isEmpty ? String(localized: "Waiting for job status") : vm.localizedProgress
        }
        if vm.activeJobId != nil {
            return vm.progressMessage.isEmpty ? String(localized: "Working…") : vm.localizedProgress
        }
        if vm.preflight == nil { return String(localized: "Inspecting IPA…") }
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
                guard vm.acceptsDroppedFile(url) else { return }
                selectedPane = .sideload
                await vm.inspectIPA(url: url)
            }
        }
        return true
    }
}
