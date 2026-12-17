import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct SideloadPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Bindable var vm: AppViewModel
    let isDropTargeted: Bool
    let onShowAddAccount: () -> Void
    let onOpenSettings: () -> Void
    @State private var showAdvanced = false
    @State private var isDropHovered = false
    @State private var showAccountRemoval = false

    public init(
        vm: AppViewModel,
        isDropTargeted: Bool = false,
        onShowAddAccount: @escaping () -> Void,
        onOpenSettings: @escaping () -> Void
    ) {
        self.vm = vm
        self.isDropTargeted = isDropTargeted
        self.onShowAddAccount = onShowAddAccount
        self.onOpenSettings = onOpenSettings
    }

    private var selectedDevice: DeviceSummaryDTO? { vm.devices.first { $0.udid == vm.selectedDeviceUDID } }
    private var isSelectedIOS: Bool { selectedDevice.map { $0.connection != "local_mac" } ?? false }
    private var selectedAccount: AccountRecordDTO? { vm.accounts.first { $0.appleId == vm.selectedAppleId } }

    private var deviceSubtitle: String {
        if vm.signingMode == .exportIpa { return String(localized: "Not required for IPA export") }
        guard let dev = selectedDevice else { return String(localized: "Connect and unlock iPhone or iPad over USB or Wi-Fi") }
        if dev.connection == "local_mac" { return String(localized: "Experimental · Installs on this Mac without Auto-Refresh") }
        return "iOS \(dev.iosVersion ?? "?") · \(vm.redact(dev.udid))"
    }

    private var accountSubtitle: String {
        guard let acct = selectedAccount else { return String(localized: "Sign in with an Apple ID to sign for iPhone or iPad") }
        if acct.isPaid { return String(localized: "Apple Developer team") }
        if let rem = acct.cachedAppIdsRemaining { return String(localized: "Free personal team · \(QLFormat.appIDsRemaining(rem))") }
        return String(localized: "Free personal team · 7-day certificate")
    }

    public var body: some View {
        ScrollView {
            QLSettingsContainer {
                packageSection
                destinationSection
                if vm.signingMode != .normalInstall { advancedSection }
                if vm.preflight != nil { installationSummary }
            }
        }
        .qlTopProgressiveBlur(height: 92)
        .confirmationDialog("Reuse modifications for this app?", isPresented: $vm.showReuseEdits) {
            Button("Reuse modifications") { vm.reusePackageEdits() }
            Button("Start fresh", role: .cancel) {}
        }
    }

    private var packageSection: some View {
        QLSettingsSection("Package") {
            if let report = vm.preflight {
                bundleInspectorCard(report)
            } else {
                emptyDropBay
            }
        }
    }

    private func bundleInspectorCard(_ report: PreflightReportDTO) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .center, spacing: QLSpacing.lg) {
                packageIconView
                packageMetadata(report)
                Spacer(minLength: QLSpacing.md)
                HStack(spacing: QLSpacing.sm) {
                    Button("Change…") { pickIPAFile() }.keyboardShortcut("o", modifiers: .command)
                    QLIconButton(icon: .close, help: String(localized: "Clear selected IPA")) { clearSelectedIPA() }
                }
                .fixedSize()
            }
            .padding(QLSpacing.lg)

            if !report.errors.isEmpty || !report.warnings.isEmpty {
                QLSettingsDivider()
                preflightDiagnosticsList(report)
            }
        }
    }

    @ViewBuilder
    private var packageIconView: some View {
        let shape = RoundedRectangle(cornerRadius: 11.5, style: .continuous)
        if let icon = vm.currentAppIcon {
            Image(nsImage: icon)
                .resizable().interpolation(.high).scaledToFill()
                .accessibilityHidden(true) // The app name next to it is read instead.
                .frame(width: 52, height: 52)
                .clipShape(shape)
                .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                .shadow(
                    color: colorScheme == .light ? Color.black.opacity(0.08) : .clear,
                    radius: colorScheme == .light ? 2 : 0, x: 0, y: colorScheme == .light ? 1 : 0
                )
        } else {
            ZStack {
                shape.fill(QLPalette.raisedSurface(for: colorScheme))
                    .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                QLIconView(.package, size: QLIconSize.emptyState).foregroundStyle(.secondary)
            }
            .frame(width: 52, height: 52)
        }
    }

    private func packageMetadata(_ report: PreflightReportDTO) -> some View {
        VStack(alignment: .leading, spacing: QLSpacing.xs) {
            HStack(alignment: .firstTextBaseline, spacing: QLSpacing.sm) {
                Text(report.displayName).font(QLType.sheetTitle).lineLimit(1)
                Text("v\(report.version)").font(QLType.captionMono).monospacedDigit().foregroundStyle(.secondary)
            }
            Text(report.bundleId).font(QLType.mono).foregroundStyle(.secondary).lineLimit(1)
            QLFlowLayout(spacing: QLSpacing.sm, lineSpacing: QLSpacing.xs) {
                Text(packageTelemetrySummary(report)).font(QLType.mono).monospacedDigit().foregroundStyle(.secondary)
                if report.isEncrypted {
                    QLSpecBadge(String(localized: "FairPlay encrypted"), tone: .danger)
                }
                if vm.usesAppleID, let acct = selectedAccount, !acct.isPaid,
                   let rem = acct.cachedAppIdsRemaining, vm.estimatedNewIDs > rem {
                    QLSpecBadge(String(localized: "Exceeds \(rem) remaining"), tone: .warning)
                }
            }
        }
    }

    private func packageTelemetrySummary(_ report: PreflightReportDTO) -> String {
        var parts: [String] = []
        if !report.architectures.isEmpty { parts.append(report.architectures.joined(separator: ", ")) }
        if let minOS = report.minimumOsVersion { parts.append("iOS \(minOS)+") }
        if vm.usesAppleID { parts.append(QLFormat.appIDs(1 + vm.includedPlugins.count)) }
        return parts.joined(separator: " · ")
    }

    private func preflightDiagnosticsList(_ report: PreflightReportDTO) -> some View {
        VStack(alignment: .leading, spacing: QLSpacing.sm) {
            ForEach(report.errors, id: \.self) { diagnosticLine($0, tone: .danger) }
            ForEach(report.warnings, id: \.self) { diagnosticLine($0, tone: .warning) }
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.md)
    }

    private func diagnosticLine(_ text: String, tone: QLTone) -> some View {
        HStack(alignment: .top, spacing: QLSpacing.sm) {
            QLIconView(.alert, size: QLIconSize.micro)
                .foregroundStyle(QLPalette.toneColor(tone, for: colorScheme))
                .padding(.top, 1)
            Text(vm.redactDiagnostic(text)).font(QLType.caption).foregroundStyle(.primary).fixedSize(horizontal: false, vertical: true)
        }
    }

    private var emptyDropBay: some View {
        let highlighted = isDropTargeted || isDropHovered
        let pillShape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)

        return Button(action: pickIPAFile) {
            HStack(alignment: .center, spacing: QLSpacing.lg) {
                QLEmptyIconWell(.uploadDrop, dimension: 52, isHighlighted: highlighted, dashed: true)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Drop an .ipa here").font(QLType.bodyMedium).foregroundStyle(.primary)
                    Text("Or choose a file to inspect and sign").font(QLType.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: QLSpacing.md)
                HStack(spacing: QLSpacing.sm) {
                    QLKeycap("⌘O")
                    Text("Choose…")
                        .font(QLType.bodyMedium)
                        .foregroundStyle(.primary)
                        .padding(.horizontal, QLSpacing.md)
                        .frame(minHeight: 28)
                        .background(QLPalette.raisedSurface(for: colorScheme), in: pillShape)
                        .overlay(pillShape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                }
            }
            .padding(QLSpacing.lg)
        }
        .buttonStyle(QLDropBayButtonStyle(isDropTargeted: isDropTargeted, isHovered: isDropHovered))
        .keyboardShortcut("o", modifiers: .command)
        .accessibilityLabel("Choose an .ipa file")
        .onHover { isDropHovered = $0 }
        .animation(reduceMotion ? nil : QLMotion.quick, value: highlighted)
    }

    private var destinationSection: some View {
        let isLocalMac = selectedDevice?.connection == "local_mac"
        let missingP12 = vm.signingMode == .pkcs12 && (vm.p12Path.isEmpty || vm.mobileprovisionPath.isEmpty)

        return QLSettingsSection("Destination & signing") {
            targetDeviceRow
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Signing mode")) {
                Picker("Signing mode", selection: $vm.signingMode) {
                    ForEach(SigningModeUI.allCases) { Text($0.label).tag($0) }
                }
                .alignedMenuPicker()
            }
            if vm.signingMode == .exportIpa { exportSigningRows }
            if missingP12 {
                QLSettingsDivider()
                QLSettingsRow(
                    String(localized: "Certificate setup required"),
                    subtitle: String(localized: "Select a .p12 certificate and .mobileprovision profile")
                ) {
                    Button("Configure in Settings…") { onOpenSettings() }
                }
            }
            if vm.usesAppleID { appleAccountRows }
            if vm.signingMode == .appleIdSideload && !isLocalMac {
                QLSettingsDivider()
                QLSettingsRow(
                    String(localized: "Auto-Refresh"),
                    subtitle: String(localized: "Renew before the earliest signing deadline")
                ) {
                    Toggle("Auto-Refresh", isOn: $vm.autoRefresh).toggleStyle(.switch).labelsHidden()
                }
            }
        }
    }

    @ViewBuilder
    private var exportSigningRows: some View {
        QLSettingsDivider()
        QLSettingsRow(String(localized: "Sign exported IPA"),
                      subtitle: String(localized: "Attach signing identity to the exported archive")) {
            Toggle("Sign exported IPA", isOn: $vm.exportSigned).toggleStyle(.switch).labelsHidden()
        }
        if vm.exportSigned {
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Export identity")) {
                Picker("Export identity", selection: $vm.exportSigning) {
                    ForEach(ExportSigning.allCases) { Text($0.rawValue).tag($0) }
                }
                .alignedMenuPicker()
            }
        }
    }

    private var targetDeviceRow: some View {
        let isExport = vm.signingMode == .exportIpa
        return QLSettingsRow(String(localized: "Target device"), subtitle: deviceSubtitle) {
            HStack(spacing: QLSpacing.sm) {
                QLStatusDot(active: !isExport && isSelectedIOS)
                Picker("Device", selection: $vm.selectedDeviceUDID) {
                    if selectedDevice == nil { Text("Select device…").tag(vm.selectedDeviceUDID) }
                    ForEach(vm.devices) { dev in
                        let name = vm.redactDeviceName(dev.name, productType: dev.productType, connection: dev.connection)
                        Text("\(name) (\(QLFormat.connectionLabel(dev.connection)))").tag(Optional(dev.udid))
                    }
                }
                .alignedMenuPicker()
                .disabled(isExport)
            }
        }
    }

    @ViewBuilder
    private var appleAccountRows: some View {
        QLSettingsDivider()
        QLSettingsRow(String(localized: "Apple ID"), subtitle: accountSubtitle) {
            HStack(spacing: QLSpacing.sm) {
                Picker("Apple ID", selection: $vm.selectedAppleId) {
                    if selectedAccount == nil {
                        Text(vm.accounts.isEmpty
                             ? String(localized: "No account added")
                             : String(localized: "Choose an Apple ID")).tag(vm.selectedAppleId)
                    }
                    ForEach(vm.accounts) { Text(vm.redact($0.appleId)).tag(Optional($0.appleId)) }
                }
                .alignedMenuPicker()

                Button(action: onShowAddAccount) { QLIconView(.plus, size: QLIconSize.micro) }
                    .accessibilityLabel("Add Apple ID")
                    .help("Add Apple ID")

                Button { showAccountRemoval = true } label: {
                    QLIconView(.minus, size: QLIconSize.micro)
                }
                .disabled(selectedAccount == nil || vm.isJobBusy)
                .accessibilityLabel("Remove selected Apple ID")
                .help("Remove selected Apple ID")
                .confirmationDialog("Remove this Apple ID?", isPresented: $showAccountRemoval, presenting: selectedAccount) { account in
                    Button("Sign Out and Keep Signing Keys") {
                        Task { await vm.removeAccount(account.appleId, keepSigningKeys: true) }
                    }
                    Button("Remove Account and Signing Keys", role: .destructive) {
                        Task { await vm.removeAccount(account.appleId, keepSigningKeys: false) }
                    }
                } message: { _ in
                    Text("Keep the signing keys if you plan to sign in again. Existing certificates still require their keys.")
                }
            }
        }

        if vm.selectedAppleId != nil {
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Apple Developer team")) {
                if vm.developerTeams.isEmpty {
                    Button("Load teams") { Task { await vm.loadDeveloperTeams() } }
                } else {
                    Picker("Apple Developer team", selection: $vm.selectedTeamID) {
                        if !vm.developerTeams.contains(where: { $0.id == vm.selectedTeamID }) {
                            Text("Choose a team").tag(vm.selectedTeamID)
                        }
                        ForEach(vm.developerTeams) { team in
                            Text(vm.redactTeamName(team.name, isPaid: team.isPaid)).tag(Optional(team.id))
                        }
                    }
                    .alignedMenuPicker()
                }
            }
        }
    }

    private var advancedSection: some View {
        QLDisclosureRow("Advanced options", isExpanded: $showAdvanced, font: QLType.sectionTitle) {
            AdvancedOptionsView(vm: vm)
        }
        .qlCard(padding: 0, radius: QLRadius.card)
    }

    private func clearSelectedIPA() {
        vm.clearIPASelection()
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

private extension View {
    func alignedMenuPicker() -> some View {
        self.pickerStyle(.menu)
            .labelsHidden()
            .fixedSize(horizontal: true, vertical: false)
    }
}

private struct QLDropBayButtonStyle: ButtonStyle {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let isDropTargeted: Bool
    let isHovered: Bool

    func makeBody(configuration: Configuration) -> some View {
        let accent = QLPalette.accent(for: colorScheme)
        let bg: Color = isDropTargeted
            ? accent.opacity(colorScheme == .dark ? 0.10 : 0.07)
            : (configuration.isPressed ? QLPalette.activeSurface(for: colorScheme)
                : (isHovered ? QLPalette.hoverSurface(for: colorScheme) : .clear))
        configuration.label
            .background(bg)
            .contentShape(Rectangle())
            .animation(reduceMotion ? nil : QLMotion.quick, value: configuration.isPressed)
            .animation(reduceMotion ? nil : QLMotion.quick, value: isHovered)
            .animation(reduceMotion ? nil : QLMotion.quick, value: isDropTargeted)
    }
}
