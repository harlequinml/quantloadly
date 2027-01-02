import SwiftUI

public struct AccountAuthSheet: View {
    private enum AuthField: Hashable {
        case appleId
        case twoFactorCode
    }

    @Environment(\.colorScheme) private var colorScheme
    @Bindable var vm: AppViewModel
    let onDismiss: () -> Void

    @State private var appleId = ""
    @State private var password = ""
    @State private var showsPassword = false
    @State private var preferSms2FA = false
    @State private var twoFactorCode = ""
    @State private var requestedPhoneId: Int?
    @FocusState private var focusedField: AuthField?

    public init(vm: AppViewModel, onDismiss: @escaping () -> Void) {
        self.vm = vm
        self.onDismiss = onDismiss
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: QLSpacing.lg) {
            if vm.pending2FASessionId != nil {
                twoFactorContent
            } else {
                signInContent
            }
        }
        .padding(QLSpacing.xl)
        .frame(width: 460)
        .interactiveDismissDisabled(vm.isAuthenticating)
        .onAppear {
            vm.authError = nil
            if let account = vm.reauthenticate { appleId = account; vm.reauthenticate = nil }
            requestedPhoneId = vm.selectedPhoneId
            focusedField = vm.pending2FASessionId == nil ? .appleId : .twoFactorCode
        }
        .onDisappear {
            password = ""
            twoFactorCode = ""
            vm.authError = nil
        }
        .onChange(of: vm.pending2FASessionId) {
            twoFactorCode = ""
            focusedField = vm.pending2FASessionId == nil ? .appleId : .twoFactorCode
        }
        .onChange(of: vm.selectedPhoneId) {
            requestedPhoneId = vm.selectedPhoneId
        }
    }

    private var signInContent: some View {
        VStack(alignment: .leading, spacing: QLSpacing.md) {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Sign in with Apple ID")
                    .font(QLType.sheetTitle)
                Text("Use a secondary Apple ID when possible — free accounts work without a paid membership")
                    .font(QLType.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(alignment: .leading, spacing: 0) {
                QLSettingsRow(String(localized: "Apple ID")) {
                    TextField(text: $appleId, prompt: Text(verbatim: "name@example.com")) {
                        Text("Apple ID")
                    }
                    .labelsHidden()
                    .textFieldStyle(.roundedBorder)
                    .frame(width: QLControlWidth.standard)
                    .focused($focusedField, equals: .appleId)
                }
                QLSettingsDivider()
                QLSettingsRow(String(localized: "Password")) {
                    passwordField
                }
                QLSettingsDivider()
                QLSettingsRow(String(localized: "2FA delivery")) {
                    Picker("2FA delivery", selection: $preferSms2FA) {
                        Text("Apple device").tag(false)
                        Text("SMS").tag(true)
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: QLControlWidth.standard)
                }
            }
            .qlCard(padding: 0, radius: QLRadius.card)

            if let hint = AppViewModel.passwordHint(password) {
                Text(hint)
                    .font(QLType.caption)
                    .foregroundStyle(QLPalette.toneColor(.warning, for: colorScheme))
                    .fixedSize(horizontal: false, vertical: true)
            }

            QLInlineNotice(
                icon: .shield,
                title: String(localized: "Remote Anisette · \(vm.anisetteProviderTitle)"),
                message: anisetteDisclosure
            ) {
                if !vm.settings.remoteConsentAccepted {
                    Button("Allow") {
                        Task { await vm.allowRemoteAnisette() }
                    }
                    .controlSize(.small)
                }
            }

            if let err = vm.authError {
                Text(vm.redactDiagnostic(displayError(err)))
                    .font(QLType.caption)
                    .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if vm.isAppleIDLocked, let url = URL(string: "https://iforgot.apple.com") {
                Link("Unlock at iforgot.apple.com", destination: url)
                    .font(QLType.caption)
            }

            signInFooter
        }
    }

    private var passwordField: some View {
        HStack(spacing: QLSpacing.xs) {
            Group {
                if showsPassword {
                    TextField("Required", text: $password)
                        .autocorrectionDisabled()
                } else {
                    SecureField("Required", text: $password)
                }
            }
            .accessibilityLabel("Password")
            .textFieldStyle(.roundedBorder)
            Button {
                showsPassword.toggle()
            } label: {
                Image(systemName: showsPassword ? "eye.slash" : "eye")
            }
            .buttonStyle(.borderless)
            .help(showsPassword ? "Hide password" : "Show password")
            .accessibilityLabel(showsPassword ? "Hide password" : "Show password")
        }
        .frame(width: QLControlWidth.standard)
    }

    private var anisetteDisclosure: String {
        let hosts = vm.anisetteProviderHosts
        let servers = hosts.isEmpty ? "" : String(localized: "Servers: \(hosts). ")
        return servers + String(localized:
            "The provider receives your IP address and provisioning metadata. Apple ID authentication goes directly to Apple."
        )
    }

    private var signInFooter: some View {
        HStack(spacing: QLSpacing.sm) {
            if vm.isAuthenticating {
                ProgressView().controlSize(.small)
            }
            Spacer()
            Button("Cancel") {
                password = ""
                vm.authError = nil
                onDismiss()
            }
            .buttonStyle(.qlSecondary)
            .keyboardShortcut(.cancelAction)
            .disabled(vm.isAuthenticating)
            Button("Sign in") {
                let email = appleId.trimmingCharacters(in: .whitespacesAndNewlines)
                let pw = password
                showsPassword = false
                Task {
                    let succeeded = await vm.signInAppleID(
                        email: email,
                        password: pw,
                        preferSms: preferSms2FA
                    )
                    password = ""
                    if succeeded {
                        appleId = ""
                        onDismiss()
                    }
                }
            }
            .keyboardShortcut(.defaultAction)
            .buttonStyle(.borderedProminent)
            .disabled(appleId.isEmpty || password.isEmpty || vm.isAuthenticating || !vm.settings.remoteConsentAccepted)
        }
    }

    private var twoFactorContent: some View {
        VStack(alignment: .leading, spacing: QLSpacing.md) {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Two-factor authentication")
                    .font(QLType.sheetTitle)
                if vm.pending2FAMethod == "sms", let phoneId = vm.selectedPhoneId {
                    let selectedPhone = vm.trustedPhones
                        .first(where: { $0.id == phoneId })?
                        .display ?? String(localized: "your trusted phone number")
                    let channel = vm.selectedPhoneMode == "voice" ? String(localized: "a phone call") : "SMS"
                    Text("Enter the 6-digit code sent via \(channel) to \(vm.redact(selectedPhone))")
                        .font(QLType.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                } else if vm.pending2FAMethod == "sms" {
                    Text("Request a code for your trusted phone number")
                        .font(QLType.caption)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    Text("Enter the 6-digit code shown on your trusted Apple device")
                        .font(QLType.caption)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Text("No code? On your iPhone open Settings → your name → Sign-In & Security → Get Verification Code.")
                        .font(QLType.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            VStack(alignment: .leading, spacing: 0) {
                if vm.trustedPhones.count > 1 {
                    QLSettingsRow(String(localized: "Phone number")) {
                        Picker("Phone number", selection: $requestedPhoneId) {
                            if requestedPhoneId == nil { Text("Default number").tag(Int?.none) }
                            ForEach(vm.trustedPhones) { phone in
                                Text(vm.redact(phone.display)).tag(Optional(phone.id))
                            }
                        }
                        .pickerStyle(.menu)
                        .labelsHidden()
                        .disabled(vm.isAuthenticating)
                        .fixedSize(horizontal: true, vertical: false)
                        .frame(maxWidth: QLControlWidth.standard, alignment: .trailing)
                    }
                    QLSettingsDivider()
                }
                QLSettingsRow(String(localized: "Verification code")) {
                    TextField(text: $twoFactorCode, prompt: Text(verbatim: "000000")) {
                        Text("Verification code")
                    }
                    .labelsHidden()
                    .textFieldStyle(.roundedBorder)
                    .font(QLType.codeInput)
                    .monospacedDigit()
                    .multilineTextAlignment(.center)
                    .frame(width: QLControlWidth.standard)
                    .focused($focusedField, equals: .twoFactorCode)
                }
            }
            .qlCard(padding: 0, radius: QLRadius.card)

            if let info = vm.smsStatusMessage {
                Text(info)
                    .font(QLType.caption)
                    .foregroundStyle(QLPalette.toneColor(.positive, for: colorScheme))
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let err = vm.authError {
                Text(vm.redactDiagnostic(displayError(err)))
                    .font(QLType.caption)
                    .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }

            twoFactorFooter
        }
    }

    private var twoFactorFooter: some View {
        HStack(spacing: QLSpacing.sm) {
            if vm.pending2FAMethod == "sms" {
                Button(vm.selectedPhoneId == requestedPhoneId && vm.selectedPhoneId != nil
                       ? String(localized: "Resend code") : String(localized: "Send code")) {
                    Task {
                        await vm.requestSMS2FA(phoneId: requestedPhoneId)
                        if vm.authError == nil {
                            twoFactorCode = ""
                            requestedPhoneId = vm.selectedPhoneId
                        }
                    }
                }
                .buttonStyle(.qlSecondary)
                .disabled(vm.isAuthenticating)
            } else {
                Button("Send via SMS") {
                    Task { await vm.requestSMS2FA(phoneId: requestedPhoneId) }
                }
                .buttonStyle(.qlSecondary)
                .disabled(vm.isAuthenticating)
            }
            if vm.isAuthenticating {
                ProgressView().controlSize(.small)
            }
            Spacer()
            Button("Cancel") {
                vm.cancel2FA()
                twoFactorCode = ""
                password = ""
                onDismiss()
            }
            .buttonStyle(.qlSecondary)
            .keyboardShortcut(.cancelAction)
            .disabled(vm.isAuthenticating)
            Button("Verify") {
                let code = twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines)
                Task {
                    if await vm.submit2FA(code: code) {
                        twoFactorCode = ""
                        password = ""
                        onDismiss()
                    }
                }
            }
            .keyboardShortcut(.defaultAction)
            .buttonStyle(.borderedProminent)
            .disabled(twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines).count != 6
                || vm.isAuthenticating || (vm.pending2FAMethod == "sms" && vm.selectedPhoneId == nil))
        }
    }

    private func displayError(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasSuffix("."), !trimmed.hasSuffix(".."), !trimmed.contains(". ") else {
            return trimmed
        }
        return String(trimmed.dropLast())
    }
}
