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
        #expect(model.smsStatusMessage != nil)
    }

    @Test @MainActor
    func theLastCodeCanBeEnteredWhenAppleSendsNoNewOne() async throws {
        let limited = #"""
        {"status":"needs_2fa","session_id":"fixture","method":"sms",\#
        "trusted_phones":[{"id":3,"display":"•• 26","push_mode":"sms"}],\#
        "selected_phone_id":3,"selected_phone_mode":"sms",\#
        "sms_error":{"code":"APPLE_SMS_UNAVAILABLE","message":"Enter the last code (code -22981)","raw_code":null,"retryable":false}}
        """#
        let daemon = try makeFakeDaemon(answers: [
            "settings.get": .init(#"{"remote_consent_accepted":true}"#),
            "accounts.login": .init(limited),
            "accounts.requestSms2fa": .init(limited)
        ])
        defer { try? FileManager.default.removeItem(at: daemon) }
        let model = AppViewModel(pendingJobFile: daemon.appendingPathExtension("job"))
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        model.settings.remoteConsentAccepted = true
        let reason = QLErrorText.describe(
            code: "APPLE_SMS_UNAVAILABLE", detail: "Enter the last code (code -22981)"
        )

        _ = await model.signInAppleID(email: "fixture@example.invalid", password: "fixture", preferSms: true)
        for _ in 0..<2 {
            #expect(model.pending2FASessionId == "fixture")
            #expect(model.selectedPhoneId == 3)
            #expect(model.authError == reason)
            #expect(model.smsStatusMessage == nil)
            await model.requestSMS2FA(phoneId: 3)
        }
    }

    @Test @MainActor
    func aRequestThatAppleTurnsAwayClosesTheCodeEntry() async throws {
        let daemon = try makeFakeDaemon(answers: [
            "settings.get": .init(#"{"remote_consent_accepted":true}"#),
            "accounts.login": .init(#"""
            {"status":"needs_2fa","session_id":"fixture","method":"sms","trusted_phones":[],\#
            "selected_phone_id":null,"selected_phone_mode":"sms","sms_error":null}
            """#),
            "accounts.requestSms2fa": .init(#"""
            {"code":-32040,"message":"HTTP 401","data":{"code":"APPLE_EDGE_REJECTED",\#
            "raw_code":"HTTP-401","message":"HTTP 401","retryable":false}}
            """#, isError: true)
        ])
        defer { try? FileManager.default.removeItem(at: daemon) }
        let model = AppViewModel(pendingJobFile: daemon.appendingPathExtension("job"))
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        model.settings.remoteConsentAccepted = true

        _ = await model.signInAppleID(email: "fixture@example.invalid", password: "fixture", preferSms: true)
        #expect(model.pending2FASessionId == "fixture")
        await model.requestSMS2FA()
        #expect(model.pending2FASessionId == nil)
        #expect(model.authError == QLErrorText.describe(code: "APPLE_EDGE_REJECTED", detail: "HTTP 401"))
    }

    @Test @MainActor
    func aPauseAfterWrongCodesClosesTheCodeEntry() async throws {
        let daemon = try makeFakeDaemon(answers: [
            "settings.get": .init(#"{"remote_consent_accepted":true}"#),
            "accounts.login": .init(#"""
            {"status":"needs_2fa","session_id":"fixture","method":"trusted_device","trusted_phones":[],\#
            "selected_phone_id":null,"selected_phone_mode":"sms","sms_error":null}
            """#),
            "accounts.submit2fa": .init(#"""
            {"code":-32040,"message":"paused","data":{"code":"APPLE_SIGN_IN_PAUSED",\#
            "raw_code":"3600","message":"Apple refused three verification codes.","retryable":false}}
            """#, isError: true)
        ])
        defer { try? FileManager.default.removeItem(at: daemon) }
        let model = AppViewModel(pendingJobFile: daemon.appendingPathExtension("job"))
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        model.settings.remoteConsentAccepted = true

        _ = await model.signInAppleID(email: "fixture@example.invalid", password: "fixture")
        #expect(model.pending2FASessionId == "fixture")
        let signedIn = await model.submit2FA(code: "000000")
        #expect(!signedIn)
        #expect(model.pending2FASessionId == nil)
        let summary = try #require(QLErrorText.summary(for: "APPLE_SIGN_IN_PAUSED"))
        #expect(model.authError?.hasPrefix(summary) == true)
        #expect(!model.isAppleIDLocked)
    }

    @Test @MainActor
    func aLockedAccountOffersToUnlockIt() async throws {
        let daemon = try makeFakeDaemon(answers: [
            "settings.get": .init(#"{"remote_consent_accepted":true}"#),
            "accounts.login": .init(#"""
            {"code":-32040,"message":"locked","data":{"code":"APPLE_ACCOUNT_LOCKED",\#
            "raw_code":"-20209","message":"locked","retryable":false}}
            """#, isError: true)
        ])
        defer { try? FileManager.default.removeItem(at: daemon) }
        let model = AppViewModel(pendingJobFile: daemon.appendingPathExtension("job"))
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        model.settings.remoteConsentAccepted = true

        #expect(!model.isAppleIDLocked)
        _ = await model.signInAppleID(email: "fixture@example.invalid", password: "fixture")
        #expect(model.isAppleIDLocked)
    }

    @Test
    func aPausedSignInSaysWhenToTryAgain() {
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let later = now.addingTimeInterval(3600).formatted(date: .abbreviated, time: .shortened)
        let text = QLErrorText.describe(
            code: "APPLE_SIGN_IN_PAUSED", detail: "Too many sign-ins", rawCode: "3600", now: now
        )
        #expect(text.contains(later))
        #expect(text.contains("Too many sign-ins"))
        // Without a time, for example while another sign-in runs.
        let summary = QLErrorText.summary(for: "APPLE_SIGN_IN_PAUSED")
        #expect(QLErrorText.describe(code: "APPLE_SIGN_IN_PAUSED", detail: "") == summary)
    }

    @Test @MainActor
    func anEarlierDaemonIsNotUsedToSignIn() async throws {
        let daemon = try makeFakeDaemon(answers: [
            "daemon.hello": .init(#"""
            {"protocol":1,"version":"1.2.6","pid":1,"transport":"socket","supports_job_status":true,\#
            "supports_anisette_server_lists":true,"supports_install_identity":true}
            """#),
            "accounts.login": .init(#"{"status":"needs_2fa","session_id":"fixture"}"#)
        ])
        let job = daemon.appendingPathExtension("job")
        try Data(UUID().uuidString.utf8).write(to: job)
        defer {
            try? FileManager.default.removeItem(at: daemon)
            try? FileManager.default.removeItem(at: job)
        }
        // The saved job keeps the earlier daemon connected.
        let model = AppViewModel(pendingJobFile: job)
        defer { model.shutdown() }
        model.client = IPCClient(mode: .stdio(executablePath: daemon.path))
        await model.bootstrap { true }
        model.settings.remoteConsentAccepted = true
        #expect(model.daemonLacksSignInLimits)

        _ = await model.signInAppleID(email: "fixture@example.invalid", password: "fixture")
        #expect(model.pending2FASessionId == nil)
        #expect(model.authError != nil)
    }

    @Test
    func aHiddenPasswordIsCheckedForTypingMistakes() {
        for password in ["Fixture1", "Aa1\"\\/<&>%+", "two words"] {
            #expect(AppViewModel.passwordHint(password) == nil)
        }
        #expect(AppViewModel.passwordHint("Fixture1 ") != nil)
        #expect(AppViewModel.passwordHint("Fixture1\n") != nil)
        #expect(AppViewModel.passwordHint("Аа1fixture") != nil)
    }

    @Test
    func aRefusedPasswordShowsTheNumberFromApple() {
        let text = QLErrorText.describe(
            code: "APPLE_INVALID_CREDENTIALS", detail: "Enter the correct password.", rawCode: "-22406"
        )
        #expect(text.contains("-22406"))
    }
}
