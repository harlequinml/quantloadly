import SwiftUI

public struct SettingsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Bindable var vm: AppViewModel
    public let isEmbedded: Bool
    @State private var agentStatus = LaunchAgentManager.currentStatus()
    @State private var helperStatus = LaunchAgentManager.helperStatus()
    @State private var agentFeedback: String?
    @State private var anisetteCheckResult: String?
    @State private var showCustomCerts = false

    public init(vm: AppViewModel, isEmbedded: Bool = false) {
        self.vm = vm
        self.isEmbedded = isEmbedded
    }

    public var body: some View {
        VStack(spacing: 0) {
            if !isEmbedded {
                headerBar
                Divider()
            }
            ScrollView {
                VStack(alignment: .leading, spacing: QLSpacing.lg) {
                    anisetteCard
                    signingModeCard
                    uploadingAndRefreshCard
                }
                .padding(QLSpacing.xl)
            }
        }
        .frame(
            minWidth: isEmbedded ? nil : 680,
            idealWidth: isEmbedded ? nil : 680,
            minHeight: isEmbedded ? nil : 580,
            idealHeight: isEmbedded ? nil : 620
        )
    }

    private var headerBar: some View {
        HStack {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Settings")
                    .font(.system(size: 16, weight: .semibold))
                Text("Anisette, signing defaults, and background refresh")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
        .padding(.horizontal, QLSpacing.xl)
        .padding(.vertical, QLSpacing.lg)
    }

    private var selectedAnisetteTestURL: String {
        switch vm.settings.anisetteMode {
        case "sidestore":
            return "https://new.ani.sidestore.io"
        case "jkcoxson":
            return "https://mac-ani.jkcoxson.com"
        case "iloader":
            return "https://ani.iloader.app"
        default:
            return vm.settings.remoteServers.first ?? "https://new.ani.sidestore.io"
        }
    }

    private var anisetteCard: some View {
        QLSettingsSection("Anisette authentication") {
            VStack(alignment: .leading, spacing: QLSpacing.sm) {
                Picker("Anisette provider", selection: Binding(
                    get: { vm.settings.anisetteMode },
                    set: { mode in
                        vm.settings.anisetteMode = mode
                        vm.settings.remoteConsentAccepted = false
                        Task { await vm.saveSettings() }
                    }
                )) {
                    Text("Auto").tag("auto")
                    Text("SideStore").tag("sidestore")
                    Text("jkcoxson").tag("jkcoxson")
                    Text("iLoader").tag("iloader")
                }
                .pickerStyle(.segmented)
                .labelsHidden()

                Toggle("Allow Remote Anisette", isOn: Binding(
                    get: { vm.settings.remoteConsentAccepted },
                    set: { allowed in
                        vm.settings.remoteConsentAccepted = allowed
                        Task { await vm.saveSettings() }
                    }
                ))
                Text(
                    "The selected Anisette server receives your IP address and device provisioning metadata. "
                        + "Quantloadly sends Apple ID authentication data directly to Apple."
                )
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.md)

            QLSettingsDivider()

            HStack(alignment: .center, spacing: QLSpacing.md) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Server diagnostics")
                        .font(.callout)
                    if let res = anisetteCheckResult {
                        Text(res)
                            .font(.system(size: 11, weight: .regular, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: QLSpacing.md)
                HStack(spacing: QLSpacing.sm) {
                    Button("Test server") {
                        let target = selectedAnisetteTestURL
                        Task { anisetteCheckResult = await vm.checkAnisetteServer(target) }
                    }
                    .disabled(!vm.settings.remoteConsentAccepted)
                    Button("Reset Anisette") {
                        Task {
                            await vm.resetAnisette()
                            anisetteCheckResult = "Anisette state cleared (will re-provision on next sign-in)"
                        }
                    }
                }
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, 10)
        }
    }

    private var signingModeCard: some View {
        QLSettingsSection("Signing mode") {
            QLSpecBadge("Resets on relaunch")
        } content: {
            Picker("Signing mode", selection: $vm.signingMode) {
                ForEach(SigningModeUI.allCases) { mode in
                    Text(mode.label).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.md)

            if vm.signingMode == .adHocSign {
                QLSettingsDivider()
                Text("Local ad-hoc signing requires TrollStore, CoreTrust, or a jailbreak on iOS")
                    .font(.caption)
                    .foregroundStyle(QLPalette.toneColor(.warning, for: colorScheme))
                    .padding(.horizontal, QLSpacing.lg)
                    .padding(.vertical, 10)
            }

            if vm.signingMode == .exportIpa {
                QLSettingsDivider()
                QLSettingsRow(
                    "Sign exported IPA",
                    subtitle: "Attach signing identity to the exported archive"
                ) {
                    Toggle("", isOn: $vm.exportSigned)
                        .toggleStyle(.switch)
                        .labelsHidden()
                }
                if vm.exportSigned {
                    QLSettingsRow("Export identity") {
                        Picker("Export identity", selection: $vm.exportSigning) {
                            ForEach(ExportSigning.allCases) { option in
                                Text(option.rawValue).tag(option)
                            }
                        }
                        .labelsHidden()
                        .frame(width: 162)
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Ignore pre-flight binary errors",
                subtitle: "Allow installing archives with architecture or encryption warnings"
            ) {
                Toggle("", isOn: $vm.settings.ignorePreflightErrors)
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .onChange(of: vm.settings.ignorePreflightErrors) { _, _ in
                        Task { await vm.saveSettings() }
                    }
            }

            QLSettingsDivider()

            customCertDisclosureRow
        }
    }

    private var customCertDisclosureRow: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(QLMotion.quick) {
                    showCustomCerts.toggle()
                }
            } label: {
                HStack(spacing: QLSpacing.sm) {
                    Text("Custom .p12 and .mobileprovision")
                        .font(.callout)
                        .foregroundStyle(.primary)
                    Spacer()
                    Image(systemName: "chevron.right")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary)
                        .rotationEffect(.degrees(showCustomCerts ? 90 : 0))
                }
                .contentShape(Rectangle())
                .padding(.horizontal, QLSpacing.lg)
                .padding(.vertical, 10)
            }
            .buttonStyle(.plain)

            if showCustomCerts {
                VStack(spacing: QLSpacing.sm) {
                    HStack(spacing: QLSpacing.md) {
                        Text(".p12 file")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .frame(width: 100, alignment: .leading)
                        TextField("Path to certificate.p12", text: $vm.p12Path)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(.callout, design: .monospaced))
                    }
                    HStack(spacing: QLSpacing.md) {
                        Text("Password")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .frame(width: 100, alignment: .leading)
                        SecureField("Certificate password", text: $vm.p12Password)
                            .textFieldStyle(.roundedBorder)
                    }
                    Toggle("Use with Apple ID", isOn: $vm.reuseDevelopmentP12)
                        .help("Reuse this development certificate and let Apple generate provisioning profiles.")
                    HStack(spacing: QLSpacing.md) {
                        Text("Provisioning")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .frame(width: 100, alignment: .leading)
                        TextField("Path to profile.mobileprovision", text: $vm.mobileprovisionPath)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(.callout, design: .monospaced))
                    }
                }
                .padding(.horizontal, QLSpacing.lg)
                .padding(.bottom, QLSpacing.md)
            }
        }
    }

    private var uploadingAndRefreshCard: some View {
        QLSettingsSection("Uploading & background refresh") {
            QLSettingsRow(
                "Dynamic upload",
                subtitle: "Stream chunks to reduce total signing time"
            ) {
                Toggle("", isOn: $vm.settings.dynamicUpload)
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .onChange(of: vm.settings.dynamicUpload) { _, _ in
                        Task { await vm.saveSettings() }
                    }
            }

            QLSettingsDivider()

            QLSettingsRow("Upload chunk size") {
                HStack(spacing: QLSpacing.sm) {
                    Text("\(vm.settings.uploadChunkMb) MB")
                        .font(.system(size: 12, weight: .regular, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                    Stepper("", value: $vm.settings.uploadChunkMb, in: 1...16)
                        .labelsHidden()
                        .onChange(of: vm.settings.uploadChunkMb) { _, _ in
                            Task { await vm.saveSettings() }
                        }
                }
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Auto-Refresh",
                subtitle: "Re-sign iPhone apps automatically before expiry"
            ) {
                Toggle("", isOn: $vm.settings.autoRefreshEnabled)
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .onChange(of: vm.settings.autoRefreshEnabled) { _, _ in
                        Task { await vm.saveSettings() }
                    }
            }

            if vm.settings.autoRefreshEnabled {
                QLSettingsDivider()
                QLSettingsRow("Schedule") {
                    Picker("", selection: $vm.settings.refreshIntervalMinutes) {
                        Text("Before expiry (Standard)").tag(Int?.none)
                        Text("Every 1 minute (Test)").tag(Optional(1))
                        Text("Every 5 minutes").tag(Optional(5))
                        Text("Every 60 minutes").tag(Optional(60))
                    }
                    .labelsHidden()
                    .frame(width: 216)
                    .onChange(of: vm.settings.refreshIntervalMinutes) { _, _ in
                        Task { await vm.saveSettings() }
                    }
                }

                if vm.settings.refreshIntervalMinutes == nil {
                    QLSettingsDivider()
                    QLSettingsRow(
                        "Refresh threshold",
                        subtitle: "Re-sign when remaining validity drops below"
                    ) {
                        HStack(spacing: QLSpacing.sm) {
                            Text("< \(vm.settings.refreshWindowHours)h")
                                .font(.system(size: 12, weight: .regular, design: .monospaced))
                                .monospacedDigit()
                                .foregroundStyle(.secondary)
                            Stepper("", value: $vm.settings.refreshWindowHours, in: 6...120, step: 6)
                                .labelsHidden()
                                .onChange(of: vm.settings.refreshWindowHours) { _, _ in
                                    Task { await vm.saveSettings() }
                                }
                        }
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Show icon in menu bar",
                subtitle: "Keep a status icon in the menu bar while Auto-Refresh runs in the background"
            ) {
                Toggle("", isOn: $vm.settings.showMenuBarIcon)
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .onChange(of: vm.settings.showMenuBarIcon) { _, _ in
                        Task { await vm.saveSettings() }
                    }
            }

            QLSettingsDivider()

            agentFooterRow
        }
    }

    private var agentFooterRow: some View {
        HStack(alignment: .center, spacing: QLSpacing.md) {
            HStack(alignment: .top, spacing: QLSpacing.sm) {
                QLStatusDot(active: agentStatus.isRegistered, size: 6)
                    .padding(.top, 5)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Background agent")
                        .font(.callout)
                    Text(agentFeedback ?? agentStatus.detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Text("Auto-Refresh helper: \(helperStatus.detail)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Text("The helper is a login item, so Auto-Refresh starts automatically after reboot or logout.")
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                }
            }
            Spacer(minLength: QLSpacing.md)
            HStack(spacing: QLSpacing.sm) {
                Button("Register agent") {
                    do {
                        try LaunchAgentManager.register()
                        agentFeedback = "Registered in Login Items"
                    } catch {
                        agentFeedback = error.localizedDescription
                    }
                    refreshAgentStatus()
                }
                Button("Unregister") {
                    do {
                        try LaunchAgentManager.unregister()
                        agentFeedback = "Background agents unregistered"
                    } catch {
                        agentFeedback = error.localizedDescription
                    }
                    refreshAgentStatus()
                }
            }
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, 10)
    }

    private func refreshAgentStatus() {
        agentStatus = LaunchAgentManager.currentStatus()
        helperStatus = LaunchAgentManager.helperStatus()
    }
}
