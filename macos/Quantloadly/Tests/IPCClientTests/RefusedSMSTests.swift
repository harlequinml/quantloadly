import Foundation
@testable import QuantloadlyDesktop
@testable import QuantloadlyIPC
import Testing

@Suite("Sign-in after a refused SMS", .timeLimit(.minutes(1)))
struct RefusedSMSTests {
    @Test @MainActor
    func theSignInStaysOpenForACodeFromADevice() async throws {
        let daemon = try makeFakeDaemon(answers: [
            "settings.get": .init(#"{"remote_consent_accepted":true}"#),
            "accounts.login": .init(#"""
            {"status":"needs_2fa","session_id":"fixture","method":"trusted_device",\#
            "trusted_phones":[{"id":3,"display":"•• 26","push_mode":"sms"},{"id":4,"display":"•• 27","push_mode":"sms"}],\#
            "selected_phone_id":null,"selected_phone_mode":"sms",\#
            "sms_error":{"code":"APPLE_SMS_UNAVAILABLE","message":"Refused (code -28248)","raw_code":null,"retryable":false}}
            """#),
            "accounts.requestSms2fa": .init(#"""
            {"status":"needs_2fa","session_id":"fixture","method":"sms",\#
            "trusted_phones":[{"id":3,"display":"•• 26","push_mode":"sms"},{"id":4,"display":"•• 27","push_mode":"sms"}],\#
            "selected_phone_id":4,"selected_phone_mode":"sms","sms_error":null}
            """#)
        ])
        defer { try? FileManager.default.removeItem(at: daemon) }
        let model = AppViewModel(pendingJobFile: daemon.appendingPathExtension("job"))
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        model.settings.remoteConsentAccepted = true

        let signedIn = await model.signInAppleID(email: "fixture@example.invalid", password: "fixture", preferSms: true)
        #expect(!signedIn)
        #expect(model.pending2FASessionId == "fixture")
        #expect(model.pending2FAMethod == "trusted_device")
        #expect(model.trustedPhones.map(\.id) == [3, 4])
        #expect(model.smsStatusMessage == nil)
        #expect(model.authError == QLErrorText.describe(code: "APPLE_SMS_UNAVAILABLE", detail: "Refused (code -28248)"))

        await model.requestSMS2FA(phoneId: 4)
        #expect(model.pending2FAMethod == "sms")
        #expect(model.selectedPhoneId == 4)
        #expect(model.authError == nil)
    }
}
