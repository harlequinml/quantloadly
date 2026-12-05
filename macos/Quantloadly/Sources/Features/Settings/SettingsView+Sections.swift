import SwiftUI

extension SettingsView {
    var signingSection: some View {
        QLSettingsSection("Signing") {
            QLSettingsRow(
                "Default signing mode",
                subtitle: "Resets to Apple ID Sideload on relaunch"
            ) {
                Picker("Default signing mode", selection: $vm.signingMode) {
                    ForEach(SigningModeUI.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .pickerStyle(.menu)
                .labelsHidden()
                .frame(width: 210)
            }

            if vm.signingMode == .adHocSign {
                QLSettingsDivider()
                adHocWarningRow
            }

            if vm.signingMode == .exportIpa {
                exportSigningRows
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Ignore pre-flight binary errors",
                subtitle: "Allow installing archives with architecture or encryption warnings"
            ) {
                Toggle("", isOn: settingsBinding(\.ignorePreflightErrors))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            QLSettingsDivider()

            customCertDisclosureRow
        }
    }

    private var adHocWarningRow: some View {
        HStack(spacing: QLSpacing.sm) {
            QLIconView(.alert, size: 13)
                .foregroundStyle(QLPalette.toneColor(.warning, for: colorScheme))
            Text("Local ad-hoc signing requires TrollStore, CoreTrust, or a jailbreak on iOS")
                .font(.system(size: 11.5))
                .foregroundStyle(QLPalette.toneColor(.warning, for: colorScheme))
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    @ViewBuilder
    private var exportSigningRows: some View {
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
            QLSettingsDivider()
            QLSettingsRow("Export identity") {
                Picker("Export identity", selection: $vm.exportSigning) {
                    ForEach(ExportSigning.allCases) { option in
                        Text(option.rawValue).tag(option)
                    }
                }
                .pickerStyle(.menu)
                .labelsHidden()
                .frame(width: 162)
            }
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
                        .font(.system(size: 13, weight: .regular))
                        .foregroundStyle(.primary)
                    Spacer()
                    QLIconView(.chevronRight, size: 11)
                        .foregroundStyle(.secondary)
                        .rotationEffect(.degrees(showCustomCerts ? 90 : 0))
                }
                .contentShape(Rectangle())
                .frame(minHeight: 38)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
            }
            .buttonStyle(.plain)

            if showCustomCerts {
                QLSettingsDivider()
                customCertFields
            }
        }
    }

    private var customCertFields: some View {
        VStack(alignment: .leading, spacing: 0) {
            certificatePathRow(
                title: ".p12 file",
                placeholder: "Path to certificate.p12",
                text: $vm.p12Path,
                extensions: ["p12", "pfx"]
            )
            QLSettingsDivider()
            QLSettingsRow("Password") {
                SecureField("Certificate password", text: $vm.p12Password)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 240)
            }
            QLSettingsDivider()
            QLSettingsRow(
                "Use with Apple ID",
                subtitle: "Reuse this development certificate and let Apple generate provisioning profiles"
            ) {
                Toggle("", isOn: $vm.reuseDevelopmentP12)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            certificatePathRow(
                title: "Provisioning",
                placeholder: "Path to profile.mobileprovision",
                text: $vm.mobileprovisionPath,
                extensions: ["mobileprovision"]
            )
        }
    }

    private func certificatePathRow(
        title: String,
        placeholder: String,
        text: Binding<String>,
        extensions: [String]
    ) -> some View {
        QLSettingsRow(title) {
            HStack(spacing: QLSpacing.xs) {
                TextField(placeholder, text: text)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12, design: .monospaced))
                    .frame(minWidth: 140, maxWidth: 240)
                if !text.wrappedValue.isEmpty {
                    Button {
                        text.wrappedValue = ""
                    } label: {
                        QLIconView(.close, size: 11)
                            .foregroundStyle(.secondary)
                            .padding(4)
                    }
                    .buttonStyle(.borderless)
                    .help("Clear path")
                }
                Button("Choose…") {
                    pickFile(extensions: extensions) { path in
                        text.wrappedValue = path
                    }
                }
            }
        }
    }

    var anisetteSection: some View {
        QLSettingsSection(
            "Anisette",
            footer: "The selected Anisette server receives your IP address and device provisioning metadata. "
                + "Quantloadly sends Apple ID authentication data directly to Apple."
        ) {
            QLSettingsRow("Provider", subtitle: "Used for Apple ID device provisioning") {
                Picker("Anisette provider", selection: Binding(
                    get: { vm.settings.anisetteMode },
                    set: { mode in
                        vm.settings.anisetteMode = mode
                        vm.settings.remoteConsentAccepted = false
                        anisetteCheckResult = nil
                        Task { await vm.saveSettings() }
                    }
                )) {
                    Text("Auto").tag("auto")
                    Text("SideStore").tag("sidestore")
                    Text("jkcoxson").tag("jkcoxson")
                    Text("iLoader").tag("iloader")
                }
                .pickerStyle(.menu)
                .labelsHidden()
                .frame(width: 160)
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Allow Remote Anisette",
                subtitle: "Required for Apple ID sign-in and team lookup"
            ) {
                Toggle("", isOn: settingsBinding(\.remoteConsentAccepted))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            QLSettingsDivider()

            anisetteDiagnosticsRow
        }
    }

    private var anisetteDiagnosticsRow: some View {
        let diagSubtitle = anisetteCheckResult ?? "Verify connectivity to \(selectedAnisetteTestURL)"
        let diagColor: Color = {
            guard let res = anisetteCheckResult else { return .secondary }
            if res.hasPrefix("OK") { return QLPalette.toneColor(.positive, for: colorScheme) }
            if res.hasPrefix("Failed") { return QLPalette.toneColor(.danger, for: colorScheme) }
            return .secondary
        }()

        return HStack(alignment: .center, spacing: QLSpacing.md) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Server diagnostics")
                    .font(.system(size: 13, weight: .regular))
                Text(diagSubtitle)
                    .font(.system(size: 11.5, design: anisetteCheckResult == nil ? .default : .monospaced))
                    .foregroundStyle(diagColor)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: QLSpacing.md)
            HStack(spacing: QLSpacing.sm) {
                if isCheckingAnisette {
                    ProgressView().controlSize(.small)
                }
                Button("Test") {
                    let target = selectedAnisetteTestURL
                    isCheckingAnisette = true
                    Task {
                        anisetteCheckResult = await vm.checkAnisetteServer(target)
                        isCheckingAnisette = false
                    }
                }
                .disabled(!vm.settings.remoteConsentAccepted || isCheckingAnisette)

                Button("Reset") {
                    Task {
                        await vm.resetAnisette()
                        anisetteCheckResult = "Anisette state cleared (will re-provision on next sign-in)"
                    }
                }
            }
        }
        .frame(minHeight: 38)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    var autoRefreshSection: some View {
        QLSettingsSection("Auto-Refresh") {
            QLSettingsRow(
                "Auto-Refresh",
                subtitle: "Re-sign iPhone apps automatically before expiry"
            ) {
                Toggle("", isOn: settingsBinding(\.autoRefreshEnabled))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.autoRefreshEnabled {
                QLSettingsDivider()
                QLSettingsRow("Schedule") {
                    Picker("", selection: settingsBinding(\.refreshIntervalMinutes)) {
                        Text("Before expiry (Standard)").tag(Int?.none)
                        Text("Every 1 minute (Test)").tag(Optional(1))
                        Text("Every 5 minutes").tag(Optional(5))
                        Text("Every 60 minutes").tag(Optional(60))
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .frame(width: 204)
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
                            Stepper("", value: settingsBinding(\.refreshWindowHours), in: 6...120, step: 6)
                                .labelsHidden()
                        }
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Show icon in menu bar",
                subtitle: "Keep a status icon in the menu bar while Auto-Refresh runs in the background"
            ) {
                Toggle("", isOn: settingsBinding(\.showMenuBarIcon))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
        }
    }

    var uploadsSection: some View {
        QLSettingsSection("Uploads") {
            QLSettingsRow(
                "Dynamic upload",
                subtitle: "Stream chunks to reduce total signing time"
            ) {
                Toggle("", isOn: settingsBinding(\.dynamicUpload))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.dynamicUpload {
                QLSettingsDivider()
                QLSettingsRow("Upload chunk size") {
                    HStack(spacing: QLSpacing.sm) {
                        Text("\(vm.settings.uploadChunkMb) MB")
                            .font(.system(size: 12, weight: .regular, design: .monospaced))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                        Stepper("", value: settingsBinding(\.uploadChunkMb), in: 1...16)
                            .labelsHidden()
                    }
                }
            }
        }
    }
}
