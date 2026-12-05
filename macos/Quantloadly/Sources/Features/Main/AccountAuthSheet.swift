import SwiftUI

public struct AccountAuthSheet: View {
    @Environment(\.colorScheme) private var colorScheme
    @Bindable var vm: AppViewModel
    let onDismiss: () -> Void

    @State private var appleId = ""
    @State private var password = ""
    @State private var preferSms2FA = false
    @State private var twoFactorCode = ""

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
        .onChange(of: vm.pending2FASessionId) {
            twoFactorCode = ""
        }
    }

    private var signInContent: some View {
        VStack(alignment: .leading, spacing: QLSpacing.md) {
            VStack(alignment: .leading, spacing: QLSpacing.xs) {
                Text("Sign in with Apple ID")
                    .font(.system(size: 15, weight: .semibold))
                Text("Use a secondary Apple ID when possible. Free accounts work without a paid certificate.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
            }

            VStack(alignment: .leading, spacing: 0) {
                QLSettingsRow("Apple ID") {
                    TextField("name@example.com", text: $appleId)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 240)
                }
                QLSettingsDivider()
                QLSettingsRow("Password") {
                    SecureField("Required", text: $password)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 240)
                }
                QLSettingsDivider()
                QLSettingsRow("2FA delivery") {
                    Picker("2FA delivery", selection: $preferSms2FA) {
                        Text("Apple device").tag(false)
                        Text("SMS").tag(true)
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 184)
                }
            }
            .qlCard(padding: 0, radius: QLRadius.card)

            if !vm.settings.remoteConsentAccepted {
                QLInlineNotice(
                    icon: .shield,
                    tone: .neutral,
                    title: "Remote Anisette: \(vm.anisetteProviderDescription)",
                    message: "The provider receives your IP address and provisioning metadata. "
                        + "Apple ID authentication goes directly to Apple.",
                    trailing: {
                        Button("Allow") {
                            Task { await vm.allowRemoteAnisette() }
                        }
                        .controlSize(.small)
                    }
                )
            }

            if let err = vm.authError {
                Text(err)
                    .font(.system(size: 11.5))
                    .foregroundStyle(QLPalette.toneColor(.danger, for: colorScheme))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }

            signInFooter
        }
    }

    private var signInFooter: some View {
        HStack(spacing: QLSpacing.sm) {
            if vm.isAuthenticating {
                ProgressView().controlSize(.small)
            }
            Spacer()
            Button("Cancel") {
                password = ""
                onDismiss()
            }
            .keyboardShortcut(.cancelAction)
            Button("Sign in") {
                let email = appleId.trimmingCharacters(in: .whitespacesAndNewlines)
                let pw = password
                Task {
                    if await vm.signInAppleID(
                        email: email,
                        password: pw,
                        savePassword: false,
                        preferSms: preferSms2FA
                    ) {
                        appleId = ""
                        password = ""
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
                    .font(.system(size: 15, weight: .semibold))
                if vm.pending2FAMethod == "sms" {
                    let selectedPhone = vm.trustedPhones
                        .first(where: { $0.id == vm.selectedPhoneId })?
                        .display ?? "your trusted phone number"
                    Text("Enter the 6-digit code sent via SMS to \(vm.redact(selectedPhone))")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                } else {
                    Text("Enter the 6-digit code shown on your trusted Apple device")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                }
            }

            VStack(alignment: .leading, spacing: 0) {
                if vm.pending2FAMethod == "sms" && vm.trustedPhones.count > 1 {
                    QLSettingsRow("Phone number") {
                        Picker("", selection: $vm.selectedPhoneId) {
                            ForEach(vm.trustedPhones) { phone in
                                Text(vm.redact(phone.display)).tag(Optional(phone.id))
                            }
                        }
                        .labelsHidden()
                        .frame(width: 200)
                    }
                    QLSettingsDivider()
                }
                QLSettingsRow("Verification code") {
                    TextField("000000", text: $twoFactorCode)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 16, weight: .medium, design: .monospaced))
                        .monospacedDigit()
                        .multilineTextAlignment(.center)
                        .frame(width: 160)
                }
            }
            .qlCard(padding: 0, radius: QLRadius.card)

            if let info = vm.smsStatusMessage {
                Text(info.trimmingCharacters(in: CharacterSet(charactersIn: ".")))
                    .font(.system(size: 11.5))
                    .foregroundStyle(QLPalette.toneColor(.positive, for: colorScheme))
            }
            if let err = vm.authError {
                Text(err)
                    .font(.system(size: 11.5))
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
                Button("Resend SMS") {
                    Task { await vm.requestSMS2FA(phoneId: vm.selectedPhoneId) }
                }
                .disabled(vm.isAuthenticating)
            } else {
                Button {
                    Task { await vm.requestSMS2FA() }
                } label: {
                    HStack(spacing: 5) {
                        QLIconView(.message, size: 13)
                        Text("Send via SMS")
                    }
                }
                .disabled(vm.isAuthenticating)
            }
            if vm.isAuthenticating {
                ProgressView().controlSize(.small)
            }
            Spacer()
            Button("Cancel") {
                vm.cancel2FA()
                twoFactorCode = ""
                onDismiss()
            }
            .keyboardShortcut(.cancelAction)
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
            .disabled(twoFactorCode.count < 6 || vm.isAuthenticating)
        }
    }
}
