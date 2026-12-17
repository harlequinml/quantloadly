import SwiftUI

extension SettingsView {
    var signingSection: some View {
        QLSettingsSection("Signing") {
            QLSettingsRow(
                String(localized: "Ignore preflight binary errors"),
                subtitle: String(localized: "Allow installing archives with architecture or encryption warnings")
            ) {
                Toggle("Ignore preflight binary errors", isOn: settingsBinding(\.ignorePreflightErrors))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            QLSettingsDivider()

            QLSettingsRow(
                String(localized: "Development certificates"),
                subtitle: String(localized: "Inspect or revoke Apple Development certificates for the active account")
            ) {
                Button("Manage…") { vm.openCertificateManager() }
                    .disabled(vm.selectedAppleId == nil || !vm.settings.remoteConsentAccepted)
            }

            QLSettingsDivider()

            customCertDisclosureRow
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
                title: String(localized: ".p12 file"),
                placeholder: String(localized: "Path to certificate.p12"),
                text: $vm.p12Path,
                extensions: ["p12", "pfx"]
            )
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Password")) {
                SecureField("Certificate password", text: $vm.p12Password)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: QLControlWidth.standard)
            }
            QLSettingsDivider()
            QLSettingsRow(
                String(localized: "Use with Apple ID"),
                subtitle: String(localized: "Reuse this development certificate and let Apple generate provisioning profiles")
            ) {
                Toggle("Use with Apple ID", isOn: $vm.reuseDevelopmentP12)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            certificatePathRow(
                title: String(localized: "Provisioning"),
                placeholder: String(localized: "Path to profile.mobileprovision"),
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
                    QLIconButton(icon: .close, help: String(localized: "Clear path")) {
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
            QLSettingsRow(String(localized: "Provider"), subtitle: String(localized: "Used for Apple ID device provisioning")) {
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
                String(localized: "Allow Remote Anisette"),
                subtitle: String(localized: "Required for Apple ID sign-in and team lookup")
            ) {
                Toggle("Allow Remote Anisette", isOn: settingsBinding(\.remoteConsentAccepted))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            QLSettingsDivider()

            QLSettingsRow(
                String(localized: "Allow custom local Anisette"),
                subtitle: String(localized: "Opt in to http:// or https:// on localhost or your LAN")
            ) {
                Toggle("Allow custom local Anisette", isOn: settingsBinding(\.allowCustomLocalAnisette))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.allowCustomLocalAnisette {
                QLSettingsDivider()
                QLSettingsRow(
                    String(localized: "Custom Anisette URL"),
                    subtitle: String(localized: "Leave blank to use the selected provider above")
                ) {
                    TextField(
                        "http://127.0.0.1:6969",
                        text: Binding(
                            get: { vm.settings.customAnisetteUrl ?? "" },
                            set: { raw in
                                let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                                vm.settings.customAnisetteUrl = trimmed.isEmpty ? nil : trimmed
                            }
                        )
                    )
                    .textFieldStyle(.roundedBorder)
                    .font(QLType.captionMono)
                    .frame(width: QLControlWidth.compact)
                    .onSubmit {
                        Task { await vm.saveSettings() }
                    }
                    Button("Save") {
                        Task { await vm.saveSettings() }
                    }
                }
            }

            QLSettingsDivider()

            anisetteDiagnosticsRow
        }
    }

    private var anisetteDiagnosticsRow: some View {
        let diagSubtitle = anisetteCheckResult?.text
            ?? String(localized: "Check connectivity to the configured provider")
        let diagColor: Color = {
            switch anisetteCheckResult?.outcome {
            case .succeeded: return QLPalette.toneColor(.positive, for: colorScheme)
            case .failed: return QLPalette.toneColor(.danger, for: colorScheme)
            case .informational, nil: return .secondary
            }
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
                    isCheckingAnisette = true
                    Task {
                        anisetteCheckResult = await vm.checkAnisetteServer()
                        isCheckingAnisette = false
                    }
                }
                .disabled(!vm.settings.remoteConsentAccepted || isCheckingAnisette)

                Button("Reset") {
                    Task {
                        anisetteCheckResult = await vm.resetAnisette()
                            ? AnisetteCheckResult(
                                text: String(localized: "State cleared — re-provisions on next sign-in"),
                                outcome: .informational
                            )
                            : nil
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
                String(localized: "Enable Auto-Refresh"),
                subtitle: String(localized: "Re-sign iPhone and iPad apps automatically before expiry")
            ) {
                Toggle("Enable Auto-Refresh", isOn: settingsBinding(\.autoRefreshEnabled))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.autoRefreshEnabled {
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Schedule")) {
                    Picker("Refresh schedule", selection: settingsBinding(\.refreshIntervalMinutes)) {
                        Text("Before expiry (Standard)").tag(Int?.none)
                        if vm.settings.refreshIntervalMinutes == 1 {
                            Text("Every 1 minute (Test)").tag(Optional(1))
                        }
                        Text("Every 5 minutes").tag(Optional(5))
                        Text("Every 60 minutes").tag(Optional(60))
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .fixedSize(horizontal: true, vertical: false)
                }

                QLSettingsDivider()
                QLSettingsRow(String(localized: "Expiry and action alerts")) {
                    Toggle("Expiry and action alerts", isOn: settingsBinding(\.notificationsEnabled))
                        .labelsHidden()
                }
                QLSettingsDivider()
                QLDisclosureRow("Diagnostics", isExpanded: $showDiagnostics) {
                    Toggle("Every 1 minute (Test)", isOn: Binding(
                        get: { vm.settings.refreshIntervalMinutes == 1 },
                        set: { enabled in
                            vm.settings.refreshIntervalMinutes = enabled ? 1 : nil
                            Task { await vm.saveSettings() }
                        }
                    )).padding()
                }
                if vm.settings.refreshIntervalMinutes == nil {
                    QLSettingsDivider()
                    QLSettingsRow(
                        String(localized: "Refresh threshold"),
                        subtitle: String(localized: "Re-sign when remaining validity drops below")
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
                String(localized: "Show icon in menu bar"),
                subtitle: String(localized: "Keep a status icon in the menu bar while Auto-Refresh runs in the background")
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
                String(localized: "Dynamic upload"),
                subtitle: String(localized: "Stream chunks to reduce total signing time")
            ) {
                Toggle("Dynamic upload", isOn: settingsBinding(\.dynamicUpload))
                    .toggleStyle(.switch)
                    .labelsHidden()
            }

            if vm.settings.dynamicUpload {
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Upload chunk size")) {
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
