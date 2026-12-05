import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct SideloadPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Bindable var vm: AppViewModel
    let isDropTargeted: Bool
    let onShowAddAccount: () -> Void
    let onOpenSettings: () -> Void
    @State private var showAdvanced = false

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
        if vm.signingMode == .exportIpa {
            return "Not required for IPA export"
        }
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
        ScrollView {
            QLSettingsContainer {
                packageSection
                destinationSection
                advancedSection
            }
        }
        .qlTopProgressiveBlur()
    }

    private var packageSection: some View {
        VStack(alignment: .leading, spacing: 7) {
            Text("Package")
                .font(.system(size: 13, weight: .semibold))
                .padding(.leading, 2)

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
                    Button("Change…") { pickIPAFile() }
                    Button {
                        clearSelectedIPA()
                    } label: {
                        QLIconView(.close, size: 12)
                            .foregroundStyle(.secondary)
                            .padding(5)
                    }
                    .buttonStyle(.borderless)
                    .help("Clear selected IPA")
                }
            }
            .padding(QLSpacing.lg)

            if !report.errors.isEmpty || !report.warnings.isEmpty {
                QLSettingsDivider()
                preflightDiagnosticsList(report)
            }
        }
        .qlCard(padding: 0, radius: QLRadius.card)
    }

    @ViewBuilder
    private var packageIconView: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous)
        if let icon = vm.currentAppIcon {
            Image(nsImage: icon)
                .resizable()
                .interpolation(.high)
                .scaledToFill()
                .frame(width: 52, height: 52)
                .clipShape(shape)
                .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                .shadow(color: Color.black.opacity(0.14), radius: 3, x: 0, y: 1.5)
        } else {
            ZStack {
                shape
                    .fill(QLPalette.raisedSurface(for: colorScheme))
                    .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                QLIconView(.package, size: 22)
                    .foregroundStyle(.secondary)
            }
            .frame(width: 52, height: 52)
        }
    }

    private func packageMetadata(_ report: PreflightReportDTO) -> some View {
        VStack(alignment: .leading, spacing: QLSpacing.xs) {
            HStack(alignment: .firstTextBaseline, spacing: QLSpacing.sm) {
                Text(report.displayName)
                    .font(.system(size: 15, weight: .semibold))
                    .lineLimit(1)
                Text("v\(report.version)")
                    .font(.system(size: 12, weight: .regular, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
            Text(report.bundleId)
                .font(.system(size: 11.5, weight: .regular, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            QLFlowLayout(spacing: 6, lineSpacing: 6) {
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
    }

    private func preflightDiagnosticsList(_ report: PreflightReportDTO) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(report.errors, id: \.self) { err in
                diagnosticLine(err, tone: .danger)
            }
            ForEach(report.warnings, id: \.self) { warn in
                diagnosticLine(warn, tone: .warning)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func diagnosticLine(_ text: String, tone: QLTone) -> some View {
        HStack(alignment: .top, spacing: QLSpacing.sm) {
            QLIconView(.alert, size: 12)
                .foregroundStyle(QLPalette.toneColor(tone, for: colorScheme))
                .padding(.top, 2)
            Text(text)
                .font(.system(size: 11.5))
                .foregroundStyle(QLPalette.toneColor(tone, for: colorScheme))
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var emptyDropBay: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.card, style: .continuous)
        let borderColor = isDropTargeted
            ? Color.accentColor.opacity(0.75)
            : QLPalette.strongHairline(for: colorScheme)
        let fillColor = isDropTargeted
            ? Color.accentColor.opacity(colorScheme == .dark ? 0.10 : 0.06)
            : QLPalette.cardSurface(for: colorScheme)

        return VStack(spacing: QLSpacing.sm) {
            QLIconView(.uploadDrop, size: 26)
                .foregroundStyle(isDropTargeted ? Color.accentColor : .secondary)
            Text("Drop an .ipa package")
                .font(.system(size: 14, weight: .medium))
            Text("Or choose a local archive to inspect and sign")
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
            Button("Select IPA…") { pickIPAFile() }
                .padding(.top, QLSpacing.xs)
        }
        .frame(maxWidth: .infinity, minHeight: 120)
        .padding(QLSpacing.lg)
        .background(fillColor, in: shape)
        .overlay(
            shape.strokeBorder(borderColor, style: StrokeStyle(lineWidth: 1, dash: [5, 4]))
        )
        .contentShape(shape)
        .onTapGesture {
            pickIPAFile()
        }
    }

    private var destinationSection: some View {
        let isLocalMac = selectedDevice?.connection == "local_mac"
        let missingP12 = vm.signingMode == .pkcs12 && (vm.p12Path.isEmpty || vm.mobileprovisionPath.isEmpty)

        return QLSettingsSection("Destination & signing") {
            targetDeviceRow

            QLSettingsDivider()

            QLSettingsRow("Signing mode") {
                Picker("Signing mode", selection: $vm.signingMode) {
                    ForEach(SigningModeUI.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .labelsHidden()
                .frame(width: 210)
            }

            if missingP12 {
                QLSettingsDivider()
                QLSettingsRow(
                    "Certificate setup required",
                    subtitle: "Select a .p12 certificate and .mobileprovision profile"
                ) {
                    Button("Configure in Settings…") {
                        onOpenSettings()
                    }
                }
            }

            if vm.usesAppleID {
                appleAccountRows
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

    private var targetDeviceRow: some View {
        let isExport = vm.signingMode == .exportIpa
        return QLSettingsRow("Target device", subtitle: deviceSubtitle) {
            HStack(spacing: QLSpacing.sm) {
                QLStatusDot(active: !isExport && isSelectedIOS, size: 7)
                Picker("Device", selection: $vm.selectedDeviceUDID) {
                    if vm.selectedDeviceUDID == nil {
                        Text("Select device…").tag(String?.none)
                    }
                    ForEach(vm.devices) { dev in
                        Text("\(dev.name) (\(QLFormat.connectionLabel(dev.connection)))")
                            .tag(Optional(dev.udid))
                    }
                }
                .labelsHidden()
                .frame(width: 210)
                .disabled(isExport)
            }
        }
    }

    @ViewBuilder
    private var appleAccountRows: some View {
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
                .frame(width: 168)

                Button(action: onShowAddAccount) {
                    QLIconView(.plus, size: 12)
                        .frame(width: 14, height: 14)
                }
                .help("Add Apple ID")

                Button {
                    Task { await vm.removeSelectedAccount() }
                } label: {
                    QLIconView(.minus, size: 12)
                        .frame(width: 14, height: 14)
                }
                .disabled(vm.selectedAppleId == nil)
                .help("Remove selected Apple ID")
            }
        }

        if vm.selectedAppleId != nil {
            QLSettingsDivider()
            QLSettingsRow("Apple Developer team") {
                if vm.developerTeams.isEmpty {
                    Button("Load teams") {
                        Task { await vm.loadDeveloperTeams() }
                    }
                } else {
                    Picker("Apple Developer team", selection: $vm.selectedTeamID) {
                        Text("Choose a team").tag(String?.none)
                        ForEach(vm.developerTeams) { team in
                            Text(team.name).tag(Optional(team.id))
                        }
                    }
                    .labelsHidden()
                    .frame(width: 210)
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
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.primary)
                    Spacer()
                    QLIconView(.chevronRight, size: 12)
                        .foregroundStyle(.secondary)
                        .rotationEffect(.degrees(showAdvanced ? 90 : 0))
                }
                .contentShape(Rectangle())
                .frame(minHeight: 38)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
            }
            .buttonStyle(.plain)

            if showAdvanced {
                Divider()
                AdvancedOptionsView(vm: vm)
            }
        }
        .qlCard(padding: 0, radius: QLRadius.card)
    }

    private func clearSelectedIPA() {
        vm.selectedIPAPath = nil
        vm.preflight = nil
        vm.currentAppIcon = nil
        vm.removedPluginPaths = []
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
