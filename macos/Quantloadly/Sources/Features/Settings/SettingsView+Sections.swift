import SwiftUI

extension SettingsView {
    var signingSection: some View {
        QLSettingsSection("Signing") {
            QLSettingsRow(
                "Signing mode",
                subtitle: "Current session · resets to Apple ID sideload on relaunch"
            ) {
                Picker("Signing mode", selection: $vm.signingMode) {
                    ForEach(SigningModeUI.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .pickerStyle(.menu)
                .labelsHidden()
                .fixedSize(horizontal: true, vertical: false)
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
                "Ignore preflight binary errors",
                subtitle: "Allow installing archives with architecture or encryption warnings"
            ) {
                Toggle("Ignore preflight binary errors", isOn: settingsBinding(\.ignorePreflightErrors))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            QLSettingsDivider()

            customCertDisclosureRow
        }
    }

    private var adHocWarningRow: some View {
        HStack(spacing: QLSpacing.sm) {
            QLIconView(.alert, size: QLIconSize.micro)
                .foregroundStyle(QLPalette.toneColor(.warning, for: colorScheme))
            Text("Local ad-hoc signing requires TrollStore, CoreTrust, or a jailbreak on iOS")
                .font(QLType.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.md)
    }

    @ViewBuilder
    private var exportSigningRows: some View {
        QLSettingsDivider()
        QLSettingsRow(
            "Sign exported IPA",
            subtitle: "Attach signing identity to the exported archive"
        ) {
            Toggle("Sign exported IPA", isOn: $vm.exportSigned)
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
                .fixedSize(horizontal: true, vertical: false)
            }
        }
    }

    private var customCertDisclosureRow: some View {
        QLDisclosureRow("Custom .p12 and .mobileprovision", isExpanded: $showCustomCerts) {
            customCertFields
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
                    .frame(width: QLControlWidth.standard)
            }
            QLSettingsDivider()
            QLSettingsRow(
                "Use with Apple ID",
                subtitle: "Reuse this development certificate and let Apple generate provisioning profiles"
            ) {
                Toggle("Use with Apple ID", isOn: $vm.reuseDevelopmentP12)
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
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        return QLSettingsRow(title) {
            HStack(spacing: QLSpacing.xs) {
                if vm.isPrivacyMode && !text.wrappedValue.isEmpty {
                    Text(vm.redactPath(text.wrappedValue))
                        .font(QLType.captionMono)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .padding(.horizontal, QLSpacing.sm)
                        .padding(.vertical, QLSpacing.xs)
                        .frame(width: QLControlWidth.compact, alignment: .leading)
                        .background(QLPalette.raisedSurface(for: colorScheme), in: shape)
                        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                } else {
                    TextField(placeholder, text: text)
                        .textFieldStyle(.roundedBorder)
                        .font(QLType.captionMono)
                        .frame(width: QLControlWidth.compact)
                }
                if !text.wrappedValue.isEmpty {
                    QLIconButton(icon: .close, help: "Clear path") {
                        text.wrappedValue = ""
                    }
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
                .fixedSize(horizontal: true, vertical: false)
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Allow Remote Anisette",
                subtitle: "Required for Apple ID sign-in and team lookup"
            ) {
                Toggle("Allow Remote Anisette", isOn: settingsBinding(\.remoteConsentAccepted))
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
                    .font(QLType.body)
                Text(diagSubtitle)
                    .font(anisetteCheckResult == nil ? QLType.caption : QLType.captionMono)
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
                        anisetteCheckResult = "State cleared — re-provisions on next sign-in"
                    }
                }
            }
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.md)
        .frame(minHeight: 44)
    }

    var autoRefreshSection: some View {
        QLSettingsSection("Auto-Refresh") {
            QLSettingsRow(
                "Enable Auto-Refresh",
                subtitle: "Re-sign iPhone and iPad apps automatically before expiry"
            ) {
                Toggle("Enable Auto-Refresh", isOn: settingsBinding(\.autoRefreshEnabled))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.autoRefreshEnabled {
                QLSettingsDivider()
                QLSettingsRow("Schedule") {
                    Picker("Refresh schedule", selection: settingsBinding(\.refreshIntervalMinutes)) {
                        Text("Before expiry (Standard)").tag(Int?.none)
                        Text("Every 1 minute (Test)").tag(Optional(1))
                        Text("Every 5 minutes").tag(Optional(5))
                        Text("Every 60 minutes").tag(Optional(60))
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .fixedSize(horizontal: true, vertical: false)
                }

                if vm.settings.refreshIntervalMinutes == nil {
                    QLSettingsDivider()
                    QLSettingsRow(
                        "Refresh threshold",
                        subtitle: "Re-sign when remaining validity drops below"
                    ) {
                        HStack(spacing: QLSpacing.sm) {
                            Text("< \(vm.settings.refreshWindowHours)h")
                                .font(QLType.captionMono)
                                .monospacedDigit()
                                .foregroundStyle(.secondary)
                            Stepper("Refresh threshold", value: settingsBinding(\.refreshWindowHours), in: 6...120, step: 6)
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
                Toggle("Show icon in menu bar", isOn: settingsBinding(\.showMenuBarIcon))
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
                Toggle("Dynamic upload", isOn: settingsBinding(\.dynamicUpload))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.dynamicUpload {
                QLSettingsDivider()
                QLSettingsRow("Upload chunk size") {
                    HStack(spacing: QLSpacing.sm) {
                        Text("\(vm.settings.uploadChunkMb) MB")
                            .font(QLType.captionMono)
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                        Stepper("Upload chunk size", value: settingsBinding(\.uploadChunkMb), in: 1...16)
                            .labelsHidden()
                    }
                }
            }
        }
    }
}
