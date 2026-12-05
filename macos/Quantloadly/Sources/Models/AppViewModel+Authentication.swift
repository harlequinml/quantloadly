import Foundation

extension AppViewModel {
    public func signInAppleID(
        email: String,
        password: String,
        savePassword: Bool,
        preferSms: Bool = false
    ) async -> Bool {
        guard let client else { return false }
        guard settings.remoteConsentAccepted else {
            authError = "Review and allow Remote Anisette to sign in."
            return false
        }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.loginAppleID(
                appleId: email,
                password: password,
                savePassword: savePassword,
                preferSms: preferSms
            )
            if res.status == "needs_2fa", let sid = res.sessionId {
                pending2FASessionId = sid
                pending2FAMethod = res.method ?? (preferSms ? "sms" : "trusted_device")
                trustedPhones = res.trustedPhones ?? []
                selectedPhoneId = res.selectedPhoneId ?? res.trustedPhones?.first?.id
                smsStatusMessage = pending2FAMethod == "sms" ? "SMS verification code requested." : nil
                appendLog("2FA code required (\(pending2FAMethod)) for \(redact(email))")
                return false
            }
            cancel2FA()
            selectedAppleId = email
            await refreshAll()
            appendLog("Signed in as \(redact(email))")
            return true
        } catch {
            authError = error.localizedDescription
            appendLog("Apple ID sign-in failed: \(error.localizedDescription)")
            return false
        }
    }

    public func requestSMS2FA(phoneId: Int? = nil) async {
        guard !isAuthenticating, let client, let sid = pending2FASessionId else { return }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.requestAppleSMS2FA(sessionId: sid, phoneId: phoneId)
            pending2FAMethod = res.method ?? "sms"
            if let phones = res.trustedPhones, !phones.isEmpty {
                trustedPhones = phones
            }
            selectedPhoneId = res.selectedPhoneId ?? phoneId ?? trustedPhones.first?.id
            smsStatusMessage = "Verification code sent via SMS."
            appendLog("Requested SMS 2FA code")
        } catch {
            resetExpired2FA(error)
            authError = error.localizedDescription
            appendLog("SMS 2FA request failed: \(error.localizedDescription)")
        }
    }

    public func submit2FA(code: String) async -> Bool {
        guard !isAuthenticating, let client, let sid = pending2FASessionId else { return false }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.submitApple2FA(sessionId: sid, code: code)
            clear2FA()
            if let email = res.account?.appleId {
                selectedAppleId = email
            }
            await refreshAll()
            appendLog("2FA verified and signed in")
            return true
        } catch {
            resetExpired2FA(error)
            authError = error.localizedDescription
            appendLog("2FA verification failed: \(error.localizedDescription)")
            return false
        }
    }

    public func cancel2FA() {
        if let client, let sessionId = pending2FASessionId {
            Task {
                do {
                    try await client.cancelApple2FA(sessionId: sessionId)
                } catch {
                    appendLog("2FA cancellation failed: \(error.localizedDescription)")
                }
            }
        }
        clear2FA()
    }

    private func resetExpired2FA(_ error: Error) {
        if case IPCClientError.remoteFailure(_, let details) = error,
           details.code == "APPLE_SESSION_EXPIRED" {
            cancel2FA()
        }
    }

    private func clear2FA() {
        pending2FASessionId = nil
        pending2FAMethod = "trusted_device"
        trustedPhones = []
        selectedPhoneId = nil
        smsStatusMessage = nil
        authError = nil
    }
}
