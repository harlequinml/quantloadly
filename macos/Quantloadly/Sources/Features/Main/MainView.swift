import AppKit
import SwiftUI
import UniformTypeIdentifiers

enum SidebarPane: String, CaseIterable, Identifiable, Hashable {
    case sideload
    case devices
    case settings
    case console

    var id: String { rawValue }

    var title: String {
        switch self {
        case .sideload: return "Sideload"
        case .devices: return "Apps & Devices"
        case .settings: return "Settings"
        case .console: return "Console"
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
    @Bindable var vm: AppViewModel
    @State private var selectedPane: SidebarPane = .sideload
    @State private var showAddAccountSheet = false
    @State private var isDropTargeted = false

    private static let pipelineStages = [
        "unpacking", "patching", "authenticating", "signing", "uploading", "installing"
    ]

    public init(vm: AppViewModel) {
        self.vm = vm
    }

    private var selectedDevice: DeviceSummaryDTO? {
        vm.devices.first(where: { $0.udid == vm.selectedDeviceUDID })
    }

    public var body: some View {
        NavigationSplitView {
            sidebarContent
                .navigationSplitViewColumnWidth(min: 196, ideal: 212, max: 236)
        } detail: {
            detailContent
                .navigationTitle(selectedPane.title)
                .qlTopProgressiveBlur()
        }
        .navigationSplitViewStyle(.balanced)
        .frame(minWidth: 780, idealWidth: 880, minHeight: 540, idealHeight: 620)
        .toolbar { mainToolbar }
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
            handleDrop(providers)
        }
        .overlay {
            if isDropTargeted {
                windowDropOverlay
            }
        }
        .animation(QLMotion.quick, value: isDropTargeted)
        .sheet(isPresented: $showAddAccountSheet) {
            AccountAuthSheet(vm: vm) {
                showAddAccountSheet = false
            }
        }
        .task {
            await vm.bootstrap()
        }
    }

    private var sidebarContent: some View {
        List(SidebarPane.allCases, selection: $selectedPane) { pane in
            HStack(spacing: QLSpacing.sm) {
                QLSidebarIcon(icon: pane.icon, isSelected: selectedPane == pane)
                Text(pane.title)
                    .font(.system(size: 13, weight: .regular))
                Spacer()
                if pane == .devices && !vm.managedApps.isEmpty {
                    Text("\(vm.managedApps.count)")
                        .font(.system(size: 11, weight: .medium, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                } else if pane == .console && vm.activeJobId != nil {
                    QLStatusDot(active: true, size: 6)
                }
            }
            .padding(.vertical, 2)
            .tag(pane)
        }
        .listStyle(.sidebar)
    }

    private var detailContent: some View {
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
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .safeAreaInset(edge: .top, spacing: 0) {
            globalNoticeStrip
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            bottomDetailBar
        }
    }

    @ViewBuilder
    private var bottomDetailBar: some View {
        let showConsole = selectedPane == .sideload && vm.showLogConsole
        let showAction = selectedPane == .sideload || vm.activeJobId != nil
        if showConsole || showAction {
            VStack(spacing: 0) {
                if showConsole {
                    Divider()
                    LogConsoleView(vm: vm, isFullPane: false)
                        .frame(height: 176)
                }
                if showAction {
                    Divider()
                    actionBar
                        .padding(.horizontal, QLSpacing.xl)
                        .padding(.vertical, QLSpacing.md)
                }
            }
            .background(Color(nsColor: .windowBackgroundColor))
        }
    }

    @ViewBuilder
    private var globalNoticeStrip: some View {
        let activeError: String? = vm.errorBanner ?? (selectedPane == .sideload ? vm.deviceDiscoveryError : nil)
        let hasRecovery = selectedPane != .devices && (vm.recoveryJobId != nil || vm.canCheckInstallation)

        if activeError != nil || hasRecovery {
            VStack(spacing: QLSpacing.sm) {
                if let err = activeError {
                    errorNoticeBar(err)
                }
                if hasRecovery {
                    recoveryNoticeBar
                }
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.top, QLSpacing.md)
            .padding(.bottom, QLSpacing.sm)
        }
    }

    private func errorNoticeBar(_ err: String) -> some View {
        let redacted = vm.redactDiagnostic(err)
        return QLInlineNotice(
            icon: .alert,
            tone: .danger,
            message: redacted,
            onDismiss: {
                if vm.errorBanner != nil {
                    vm.errorBanner = nil
                } else {
                    vm.deviceDiscoveryError = nil
                }
            },
            trailing: {
                Button {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(redacted, forType: .string)
                } label: {
                    HStack(spacing: 4) {
                        QLIconView(.copy, size: 12)
                        Text("Copy")
                    }
                }
                .controlSize(.small)
            }
        )
    }

    private var recoveryNoticeBar: some View {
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
                    Button("Check installation on device") {
                        Task {
                            await vm.verifyInstallationOnDevice()
                            selectedPane = .devices
                        }
                    }
                    .controlSize(.small)
                }
            }
        }
    }

    @ToolbarContentBuilder
    private var mainToolbar: some ToolbarContent {
        ToolbarItemGroup {
            Button {
                Task { await vm.refreshAll() }
            } label: {
                QLIconView(.refresh, size: 15)
            }
            .accessibilityLabel("Refresh devices")
            .keyboardShortcut("r", modifiers: .command)
            .help("Rescan connected devices (⌘R)")

            Button {
                withAnimation(QLMotion.quick) {
                    if selectedPane == .sideload {
                        vm.showLogConsole.toggle()
                    } else {
                        selectedPane = .console
                    }
                }
            } label: {
                let consoleActive = (vm.showLogConsole && selectedPane == .sideload) || selectedPane == .console
                QLIconView(.console, size: 15)
                    .foregroundStyle(consoleActive ? Color.accentColor : .primary)
            }
            .accessibilityLabel("Console")
            .keyboardShortcut("l", modifiers: .command)
            .help("Toggle Console (⌘L)")

            Button {
                vm.isPrivacyMode.toggle()
                Task { await vm.saveSettings() }
            } label: {
                QLIconView(vm.isPrivacyMode ? .eyeOff : .eye, size: 15)
                    .foregroundStyle(vm.isPrivacyMode ? Color.accentColor : .primary)
            }
            .accessibilityLabel("Hide sensitive data")
            .help("Mask Apple IDs, UDIDs, and personal paths")
        }
    }

    private var actionBar: some View {
        HStack(spacing: QLSpacing.md) {
            Text(readinessSummary)
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
                .lineLimit(1)

            Spacer()

            if vm.activeJobId != nil {
                pipelineProgressStrip
            } else {
                Button(vm.signingMode == .exportIpa ? "Export IPA" : "Install") {
                    Task { await vm.startJob() }
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    vm.selectedIPAPath == nil
                        || vm.recoveryJobId != nil
                        || (vm.signingMode != .exportIpa && vm.selectedDeviceUDID == nil)
                )
            }
        }
    }

    private var readinessSummary: String {
        if vm.recoveryJobId != nil {
            return vm.progressMessage.isEmpty ? "Waiting for job status" : vm.progressMessage
        }
        if vm.activeJobId != nil {
            return vm.progressMessage.isEmpty ? "Working…" : vm.progressMessage
        }
        if vm.selectedIPAPath == nil {
            return "Select an .ipa package to begin"
        }
        if vm.signingMode == .exportIpa {
            return vm.signingSummary
        }
        if let dev = selectedDevice {
            return "\(vm.signingSummary) · \(dev.name)"
        }
        return "Connect an iPhone or iPad to install"
    }

    private var pipelineProgressStrip: some View {
        let currentIdx = Self.pipelineStages.firstIndex(of: vm.progressStage.lowercased()) ?? 0
        return HStack(spacing: QLSpacing.md) {
            HStack(spacing: QLSpacing.xs) {
                ForEach(0..<Self.pipelineStages.count, id: \.self) { idx in
                    let isDone = idx < currentIdx
                    let isActive = idx == currentIdx
                    Capsule()
                        .fill(
                            isDone || isActive
                                ? Color.accentColor.opacity(isActive ? 1.0 : 0.55)
                                : QLPalette.strongHairline(for: colorScheme)
                        )
                        .frame(width: 16, height: 4)
                }
            }
            .animation(QLMotion.quick, value: currentIdx)

            Text("\(vm.progressStage.capitalized) \(vm.progressPercent)%")
                .font(.system(size: 12, weight: .regular, design: .monospaced))
                .monospacedDigit()
                .foregroundStyle(.secondary)

            Button("Cancel") {
                Task { await vm.cancelActiveJob() }
            }
        }
    }

    private var windowDropOverlay: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.panel, style: .continuous)
        return ZStack {
            shape
                .fill(Color.accentColor.opacity(colorScheme == .dark ? 0.08 : 0.05))
                .overlay(
                    shape.strokeBorder(Color.accentColor.opacity(0.6), lineWidth: 1.5)
                )
                .padding(QLSpacing.sm)
            HStack(spacing: QLSpacing.sm) {
                QLIconView(.uploadDrop, size: 16)
                Text("Drop .ipa to inspect")
                    .font(.system(size: 13, weight: .medium))
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(.regularMaterial, in: Capsule())
            .overlay(Capsule().strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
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
