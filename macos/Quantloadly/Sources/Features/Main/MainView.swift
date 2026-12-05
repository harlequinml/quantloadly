import AppKit
import SwiftUI
import UniformTypeIdentifiers

private enum SidebarPane: String, CaseIterable, Identifiable, Hashable {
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

    var systemImage: String {
        switch self {
        case .sideload: return "square.and.arrow.down"
        case .devices: return "iphone.gen3"
        case .settings: return "gearshape.fill"
        case .console: return "terminal.fill"
        }
    }

    var tint: Color {
        switch self {
        case .sideload: return .blue
        case .devices: return .teal
        case .settings: return .gray
        case .console: return .indigo
        }
    }
}

public struct MainView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Bindable var vm: AppViewModel
    @State private var selectedPane: SidebarPane? = .sideload
    @State private var showAdvanced = false
    @State private var showAddAccountSheet = false
    @State private var isDropTargeted = false

    private static let pipelineStages = [
        "unpacking", "patching", "authenticating", "signing", "uploading", "installing"
    ]

    public init(vm: AppViewModel) {
        self.vm = vm
    }

    private var activePane: SidebarPane {
        selectedPane ?? .sideload
    }

    private var selectedDevice: DeviceSummaryDTO? {
        vm.devices.first(where: { $0.udid == vm.selectedDeviceUDID })
    }

    private var isSelectedIOS: Bool {
        guard let dev = selectedDevice else { return false }
        return dev.connection != "local_mac"
    }

    private var selectedAccount: AccountRecordDTO? {
        vm.accounts.first(where: { $0.appleId == vm.selectedAppleId })
    }

    private var deviceSubtitle: String {
        guard let dev = selectedDevice else {
            return "Connect and unlock iPhone over USB or Wi-Fi"
        }
        if dev.connection == "local_mac" {
            return "Installs to /Applications on this Mac (no Auto-Refresh)"
        }
        return "iOS \(dev.iosVersion ?? "?") · \(vm.redact(dev.udid))"
    }

    private var accountSubtitle: String {
        guard let acct = selectedAccount else {
            return "Sign in with an Apple ID to sign for iPhone"
        }
        if acct.isPaid {
            return "Apple Developer team"
        }
        if let rem = acct.cachedAppIdsRemaining {
            return "Free personal team · \(QLFormat.appIDsRemaining(rem))"
        }
        return "Free personal team · 7-day certificate"
    }

    public var body: some View {
        NavigationSplitView {
            sidebarContent
                .navigationSplitViewColumnWidth(min: 204, ideal: 216, max: 240)
        } detail: {
            detailContent
                .navigationTitle(activePane.title)
        }
        .navigationSplitViewStyle(.balanced)
        .frame(minWidth: 820, idealWidth: 880, minHeight: 560, idealHeight: 620)
        .toolbar { mainToolbar }
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
            handleDrop(providers)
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
                QLSidebarIcon(systemName: pane.systemImage, tint: pane.tint)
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
        VStack(spacing: 0) {
            Group {
                switch activePane {
                case .sideload:
                    sideloadPane
                case .devices:
                    DevicesAndAppsView(vm: vm, isEmbedded: true)
                case .settings:
                    SettingsView(vm: vm, isEmbedded: true)
                case .console:
                    LogConsoleView(vm: vm, isFullPane: true)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if activePane == .sideload && vm.showLogConsole {
                Divider()
                LogConsoleView(vm: vm, isFullPane: false)
                    .frame(height: 176)
            }

            if activePane == .sideload || vm.activeJobId != nil {
                Divider()
                actionBar
                    .padding(.horizontal, QLSpacing.xl)
                    .padding(.vertical, QLSpacing.md)
            }
        }
    }

    @ToolbarContentBuilder
    private var mainToolbar: some ToolbarContent {
        ToolbarItemGroup {
            Button {
                Task { await vm.refreshAll() }
            } label: {
                Label("Refresh devices", systemImage: "arrow.clockwise")
            }
            .keyboardShortcut("r", modifiers: .command)
            .help("Rescan connected devices (⌘R)")

            Button {
                withAnimation(QLMotion.quick) {
                    if activePane == .sideload {
                        vm.showLogConsole.toggle()
                    } else {
                        selectedPane = .console
                    }
                }
            } label: {
                Label("Console", systemImage: "terminal")
                    .foregroundStyle(
                        (vm.showLogConsole && activePane == .sideload) || activePane == .console
                            ? Color.accentColor
                            : .primary
                    )
            }
            .keyboardShortcut("l", modifiers: .command)
            .help("Toggle Console (⌘L)")

            Button {
                vm.isPrivacyMode.toggle()
                Task { await vm.saveSettings() }
            } label: {
                Label(
                    "Hide sensitive data",
                    systemImage: vm.isPrivacyMode ? "eye.slash.fill" : "eye"
                )
                .foregroundStyle(vm.isPrivacyMode ? Color.accentColor : .primary)
            }
            .help("Mask Apple IDs, UDIDs, and personal paths")
        }
    }

    private var sideloadPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: QLSpacing.lg) {
                packageSection
                destinationSection
                advancedSection
            }
            .padding(QLSpacing.xl)
        }
    }

    private var packageSection: some View {
        VStack(alignment: .leading, spacing: QLSpacing.sm) {
            Text("Package")
                .font(.system(size: 13, weight: .medium))

            if let report = vm.preflight {
                bundleInspectorCard(report)
            } else {
                emptyDropBay
            }
        }
    }

    private func bundleInspectorCard(_ report: PreflightReportDTO) -> some View {
        HStack(alignment: .center, spacing: QLSpacing.lg) {
            if let icon = vm.currentAppIcon {
                Image(nsImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFill()
                    .frame(width: 56, height: 56)
                    .clipShape(RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous)
                            .strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.5)
                    )
                    .shadow(color: Color.black.opacity(0.18), radius: 4, x: 0, y: 2)
            } else {
                ZStack {
                    RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous)
                        .fill(QLPalette.raisedSurface(for: colorScheme))
                        .overlay(
                            RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous)
                                .strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 1)
                        )
                    Image(systemName: "app.badge.checkmark")
                        .font(.system(size: 24, weight: .regular))
                        .foregroundStyle(.secondary)
                }
                .frame(width: 56, height: 56)
            }

            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                HStack(alignment: .firstTextBaseline, spacing: QLSpacing.sm) {
                    Text(report.displayName)
                        .font(.system(size: 16, weight: .medium))
                        .lineLimit(1)
                    Text("v\(report.version)")
                        .font(.system(size: 12, weight: .regular, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                Text(report.bundleId)
                    .font(.system(size: 12, weight: .regular, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                HStack(spacing: QLSpacing.sm) {
                    if !report.architectures.isEmpty {
                        QLSpecBadge(report.architectures.joined(separator: ", "))
                    }
                    if let minOS = report.minimumOsVersion {
                        QLSpecBadge("iOS \(minOS)+")
                    }
                    QLSpecBadge(QLFormat.appIDs(report.appIdsRequired))
                    if report.isEncrypted {
                        QLSpecBadge("FairPlay encrypted", tone: .danger)
                    }
                }
                .padding(.top, QLSpacing.xs)
            }

            Spacer(minLength: QLSpacing.md)

            Button("Change IPA…") { pickIPAFile() }
        }
        .qlCard(padding: QLSpacing.lg, radius: QLRadius.card)
    }

    private var emptyDropBay: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous)
        let borderColor = isDropTargeted
            ? Color.accentColor.opacity(0.75)
            : QLPalette.hairline(for: colorScheme).opacity(1.6)
        let fillColor = isDropTargeted
            ? Color.accentColor.opacity(colorScheme == .dark ? 0.10 : 0.06)
            : QLPalette.cardSurface(for: colorScheme)

        return VStack(spacing: QLSpacing.sm) {
            Image(systemName: "arrow.down.doc")
                .font(.system(size: 24, weight: .regular))
                .foregroundStyle(isDropTargeted ? Color.accentColor : .secondary)
            Text("Drop an .ipa package")
                .font(.system(size: 14, weight: .medium))
            Text("Or choose a local archive to inspect and sign")
                .font(.caption)
                .foregroundStyle(.secondary)
            Button("Select IPA…") { pickIPAFile() }
                .padding(.top, QLSpacing.xs)
        }
        .frame(maxWidth: .infinity, minHeight: 116)
        .padding(QLSpacing.lg)
        .background(fillColor, in: shape)
        .overlay(
            shape.strokeBorder(
                borderColor,
                style: StrokeStyle(lineWidth: 1, dash: [5, 4])
            )
        )
    }

    private var destinationSection: some View {
        let isLocalMac = selectedDevice?.connection == "local_mac"
        return QLSettingsSection("Destination & signing") {
            QLSettingsRow("Target device", subtitle: deviceSubtitle) {
                HStack(spacing: QLSpacing.sm) {
                    QLStatusDot(active: isSelectedIOS, size: 8)
                    Picker("Device", selection: $vm.selectedDeviceUDID) {
                        if vm.selectedDeviceUDID == nil {
                            Text("Select device…").tag(String?.none)
                        }
                        ForEach(vm.devices) { dev in
                            Text("\(dev.name) (\(connectionLabel(dev.connection)))")
                                .tag(Optional(dev.udid))
                        }
                    }
                    .labelsHidden()
                    .frame(width: 224)
                }
            }

            QLSettingsDivider()

            QLSettingsRow("Apple ID", subtitle: accountSubtitle) {
                HStack(spacing: QLSpacing.sm) {
                    Picker("Apple ID", selection: $vm.selectedAppleId) {
                        if vm.accounts.isEmpty {
                            Text("No account added").tag(String?.none)
                        }
                        ForEach(vm.accounts) { acct in
                            Text(vm.redact(acct.appleId)).tag(Optional(acct.appleId))
                        }
                    }
                    .labelsHidden()
                    .frame(width: 196)

                    Button {
                        showAddAccountSheet = true
                    } label: {
                        Image(systemName: "plus")
                            .frame(width: 14, height: 14)
                    }
                    .help("Add Apple ID")

                    Button {
                        Task { await vm.removeSelectedAccount() }
                    } label: {
                        Image(systemName: "minus")
                            .frame(width: 14, height: 14)
                    }
                    .disabled(vm.selectedAppleId == nil)
                    .help("Remove selected Apple ID")
                }
            }

            QLSettingsDivider()

            QLSettingsRow("Signing mode") {
                Picker("Signing mode", selection: $vm.signingMode) {
                    ForEach(SigningModeUI.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .labelsHidden()
                .frame(width: 200)
            }

            if vm.usesAppleID && vm.selectedAppleId != nil {
                QLSettingsDivider()
                QLSettingsRow("Apple Developer team") {
                    if vm.developerTeams.isEmpty {
                        Button("Load teams") { Task { await vm.loadDeveloperTeams() } }
                    } else {
                        Picker("Apple Developer team", selection: $vm.selectedTeamID) {
                            Text("Choose a team").tag(String?.none)
                            ForEach(vm.developerTeams) { team in
                                Text(team.name).tag(Optional(team.id))
                            }
                        }
                        .labelsHidden()
                        .frame(width: 230)
                    }
                }
            }

            if vm.signingMode == .appleIdSideload && !isLocalMac {
                QLSettingsDivider()
                QLSettingsRow(
                    "Auto-Refresh",
                    subtitle: "Re-sign automatically before the 7-day certificate expires"
                ) {
                    Toggle("", isOn: $vm.autoRefresh)
                        .toggleStyle(.switch)
                        .labelsHidden()
                }
            }
        }
    }

    private var advancedSection: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(QLMotion.standard) {
                    showAdvanced.toggle()
                }
            } label: {
                HStack(spacing: QLSpacing.sm) {
                    Text("Advanced options")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(.primary)
                    Spacer()
                    Image(systemName: "chevron.right")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary)
                        .rotationEffect(.degrees(showAdvanced ? 90 : 0))
                }
                .contentShape(Rectangle())
                .padding(.horizontal, QLSpacing.lg)
                .padding(.vertical, QLSpacing.md)
            }
            .buttonStyle(.plain)

            if showAdvanced {
                Divider()
                AdvancedOptionsView(vm: vm)
            }
        }
        .qlCard(padding: 0, radius: QLRadius.card)
    }

    private var actionBar: some View {
        VStack(alignment: .leading, spacing: QLSpacing.sm) {
            if let err = vm.errorBanner ?? vm.deviceDiscoveryError {
                errorBannerView(err)
            }
            if vm.recoveryJobId != nil {
                Button("Reconnect to job", action: vm.reconnectToJob)
            }
            if vm.canCheckInstallation {
                Button("Check installation on device") {
                    Task {
                        await vm.verifyInstallationOnDevice()
                        selectedPane = .devices
                    }
                }
            }

            HStack(spacing: QLSpacing.md) {
                Text(readinessSummary)
                    .font(.caption)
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

    private func errorBannerView(_ err: String) -> some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        let danger = QLPalette.toneColor(.danger, for: colorScheme)
        return HStack(spacing: QLSpacing.sm) {
            Image(systemName: "exclamationmark.triangle")
                .foregroundStyle(danger)
            Text(vm.redactDiagnostic(err))
                .font(.caption)
                .lineLimit(2)
            Spacer()
            Button("Copy") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(vm.redactDiagnostic(err), forType: .string)
            }
            .controlSize(.small)
            Button {
                vm.errorBanner = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.caption)
            }
            .buttonStyle(.borderless)
            .help("Dismiss error")
        }
        .padding(QLSpacing.sm)
        .background(danger.opacity(colorScheme == .dark ? 0.12 : 0.08), in: shape)
        .overlay(shape.strokeBorder(danger.opacity(0.28), lineWidth: 1))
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
                                : QLPalette.hairline(for: colorScheme).opacity(1.8)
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

    private func connectionLabel(_ raw: String) -> String {
        switch raw.lowercased() {
        case "usb": return "USB"
        case "wifi": return "Wi-Fi"
        case "local_mac": return "Local Mac"
        default: return raw.uppercased()
        }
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

    private func pickIPAFile() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "ipa") ?? .data]
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            Task { await vm.inspectIPA(url: url) }
        }
    }
}
