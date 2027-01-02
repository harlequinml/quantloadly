import Foundation

extension AppViewModel {
    public func signInAppleID(
        email: String,
        password: String,
        preferSms: Bool = false
    ) async -> Bool {
        guard !isAuthenticating, pending2FASessionId == nil, let client else { return false }
        guard settings.remoteConsentAccepted else {
            authError = String(localized: "Review and allow Remote Anisette to sign in")
            return false
        }
        // An earlier daemon is kept only while it may own a job. It would sign in without the
        // limits that protect the account.
        guard !daemonLacksSignInLimits else {
            authError = String(
                localized: "An earlier background service is finishing a job. Reopen Quantloadly after it ends, then sign in."
            )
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
                preferSms: preferSms
            )
            if res.status == "needs_2fa", let sid = res.sessionId {
                pending2FASessionId = sid
                pending2FAMethod = res.method ?? (preferSms ? "sms" : "trusted_device")
                trustedPhones = res.trustedPhones ?? []
                selectedPhoneId = res.selectedPhoneId
                selectedPhoneMode = res.selectedPhoneMode ?? "sms"
                showSMSResult(res.smsError)
                appendLog("2FA code required (\(pending2FAMethod)) for \(redact(email))")
                return false
            }
            guard res.status == "authenticated", let account = res.account else {
                throw IPCClientError.invalidResponse
            }
            selectSignedInAccount(account)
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
            guard pending2FASessionId == sid else { return }
            guard res.sessionId == sid, let deliveredTo = res.selectedPhoneId else {
                throw IPCClientError.invalidResponse
            }
            pending2FAMethod = res.method ?? "sms"
            if let phones = res.trustedPhones, !phones.isEmpty {
                trustedPhones = phones
            }
            selectedPhoneId = deliveredTo
            selectedPhoneMode = res.selectedPhoneMode ?? "sms"
            showSMSResult(res.smsError)
        } catch {
            guard pending2FASessionId == sid else { return }
            resetExpired2FA(error)
            authError = error.localizedDescription
            appendLog("SMS 2FA request failed: \(error.localizedDescription)")
        }
    }

    public func submit2FA(code: String) async -> Bool {
        guard !isAuthenticating, let client, let sid = pending2FASessionId else { return false }
        guard code.utf8.count == 6, code.utf8.allSatisfy({ (48...57).contains($0) }) else {
            authError = String(localized: "Enter a 6-digit verification code")
            return false
        }
        isAuthenticating = true
        authError = nil
        smsStatusMessage = nil
        defer { isAuthenticating = false }
        do {
            let res = try await client.submitApple2FA(sessionId: sid, code: code)
            guard pending2FASessionId == sid else { return false }
            guard res.status == "authenticated", let account = res.account else {
                throw IPCClientError.invalidResponse
            }
            clear2FA()
            selectSignedInAccount(account)
            await refreshAll()
            appendLog("2FA verified and signed in")
            return true
        } catch {
            guard pending2FASessionId == sid else { return false }
            resetExpired2FA(error)
            authError = error.localizedDescription
            appendLog("2FA verification failed: \(error.localizedDescription)")
            return false
        }
    }

    /// Apple can refuse a new SMS and still accept the last code. The phone stays selected then.
    private func showSMSResult(_ refusal: SMSErrorDTO?) {
        if let refusal {
            authError = QLErrorText.describe(code: refusal.code, detail: refusal.message)
            appendLog("SMS 2FA request failed: \(refusal.message)")
        } else if pending2FAMethod == "sms", selectedPhoneId != nil {
            smsStatusMessage = String(localized: "Verification code requested")
            appendLog("Requested a phone verification code")
        }
    }

    private func selectSignedInAccount(_ account: AccountRecordDTO) {
        if let index = accounts.firstIndex(where: { $0.appleId == account.appleId }) {
            accounts[index] = account
        } else {
            accounts.append(account)
        }
        selectedAppleId = account.appleId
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

    /// Warns about input that is easy to miss in a hidden password. The password is sent unchanged.
    nonisolated static func passwordHint(_ password: String) -> String? {
        if password != password.trimmingCharacters(in: .whitespacesAndNewlines) {
            return String(localized: "The password starts or ends with a space.")
        }
        if password.unicodeScalars.contains(where: { !$0.isASCII }) {
            return String(localized: "The password contains characters outside the English layout. Check the keyboard language.")
        }
        return nil
    }

    /// Errors after which the daemon has closed the challenge.
    private static let final2FAErrors: Set<String> = [
        "APPLE_SESSION_EXPIRED", "APPLE_SIGN_IN_PAUSED", "APPLE_ACCOUNT_LOCKED", "APPLE_INVALID_CREDENTIALS"
    ]

    /// Whether the last sign-in ended because Apple has locked the account.
    public var isAppleIDLocked: Bool {
        guard let authError, let locked = QLErrorText.summary(for: "APPLE_ACCOUNT_LOCKED") else { return false }
        return authError.hasPrefix(locked)
    }

    /// Closes a challenge that Apple no longer accepts. `HTTP-401` is a refused request for a code.
    private func resetExpired2FA(_ error: Error) {
        if case IPCClientError.remoteFailure(_, let details) = error,
           Self.final2FAErrors.contains(details.code) || details.rawCode == "HTTP-401" {
            cancel2FA()
        }
    }

    private func clear2FA() {
        pending2FASessionId = nil
        pending2FAMethod = "trusted_device"
        trustedPhones = []
        selectedPhoneId = nil
        selectedPhoneMode = "sms"
        smsStatusMessage = nil
        authError = nil
    }
}
