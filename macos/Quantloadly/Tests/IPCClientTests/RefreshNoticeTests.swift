import Foundation
@testable import QuantloadlyHelper
import QuantloadlyIPC
import Testing

@Suite("Auto-Refresh result notifications")
struct RefreshNoticeTests {
    private func report(_ json: String) throws -> RefreshReport {
        try #require(RefreshReport(output: Data("log line\n\(json)\n".utf8)))
    }

    private func summary(_ apps: [(String, String?)]) throws -> RefreshReport {
        let rows = apps.map { name, code in
            #"{"id":"\#(name.lowercased())","name":"\#(name)","error_code":\#(code.map { "\"\($0)\"" } ?? "null")}"#
        }
        let failed = apps.filter { $0.1 != nil }.count
        return try report(
            #"{"refreshed":\#(apps.count - failed),"failed":\#(failed),"skipped":0,"apps":[\#(rows.joined(separator: ","))]}"#
        )
    }

    @Test
    func successNamesTheApps() throws {
        let report = try summary([("Notes", nil), ("Music", nil)])
        let notice = try #require(RefreshNotice(report: report, timedOut: false))
        #expect(notice.body.contains("Notes") && notice.body.contains("Music"))
        #expect(notice.failedApps.isEmpty)
        #expect(notice.failure == nil)
        #expect(report.summary?.contains("2") == true)
    }

    @Test
    func failureGivesTheReasonOfEachApp() throws {
        let locked = try #require(QLErrorText.summary(for: "DEVICE_LOCKED"))
        let failed = try #require(RefreshNotice(report: summary([("Music", "DEVICE_LOCKED")]), timedOut: false))
        #expect(failed.body == "Music: \(locked)")
        #expect(failed.failedApps == ["music"])

        let partly = try #require(
            RefreshNotice(report: summary([("Notes", nil), ("Music", "DEVICE_LOCKED")]), timedOut: false)
        )
        #expect(partly.body.contains("Notes") && partly.body.contains(locked))
        #expect(partly.failedApps == ["music"])
        let complete = try #require(RefreshNotice(report: summary([("Notes", nil)]), timedOut: false))
        #expect(Set([failed.headline, partly.headline, complete.headline]).count == 3)

        let missing = try #require(
            RefreshNotice(report: summary([("Music", "CONFIG_INVALID")]), timedOut: false, missingInputs: ["music"])
        )
        #expect(missing.body.contains("IPA"))
        // A code from a later daemon still leads to the app.
        #expect(try RefreshNotice(report: summary([("Music", "FUTURE")]), timedOut: false)?.body.isEmpty == false)
    }

    @Test
    func privacyModeHidesTheNames() throws {
        let report = try summary([("Notes", nil), ("Music", "DEVICE_LOCKED")])
        let notice = try #require(RefreshNotice(report: report, timedOut: false, hidesNames: true))
        #expect(!notice.body.contains("Notes") && !notice.body.contains("Music"))
    }

    @Test
    func runsWithoutAnOutcomeStaySilent() throws {
        #expect(try RefreshNotice(report: summary([]), timedOut: false) == nil)
        #expect(try RefreshNotice(report: summary([("Music", "DEVICE_BUSY")]), timedOut: false) == nil)
        #expect(try RefreshNotice(report: report(#"{"error_code":"JOB_CANCELLED"}"#), timedOut: false) == nil)
        let busy = try report(#"{"error_code":"DEVICE_BUSY"}"#)
        #expect(busy.isBusy && busy.summary == nil)
        #expect(RefreshNotice(report: busy, timedOut: false) == nil)
    }

    @Test
    func runsWithoutASummaryAreFailures() throws {
        #expect(RefreshReport(output: Data("panic".utf8)) == nil)
        #expect(RefreshReport(output: Data("{}".utf8)) == nil)
        let crashed = try #require(RefreshNotice(report: nil, timedOut: false))
        let timedOut = try #require(RefreshNotice(report: nil, timedOut: true))
        #expect(crashed.body != timedOut.body)
        let offline = try #require(RefreshNotice(report: report(#"{"error_code":"ENV_OFFLINE"}"#), timedOut: false))
        #expect(offline.body == QLErrorText.summary(for: "ENV_OFFLINE"))
    }

    @Test
    func retriesThatFailAlikeAreAnnouncedOnceADay() throws {
        let now = Date.now
        let locked = try #require(RefreshNotice(report: summary([("Music", "DEVICE_LOCKED")]), timedOut: false))
        #expect(!locked.repeats(nil, from: nil))
        #expect(locked.repeats(locked.failure, from: now, now: now + 300))
        #expect(!locked.repeats(locked.failure, from: now, now: now + RefreshNotice.repeatInterval))
        let offline = try #require(RefreshNotice(report: summary([("Music", "ENV_OFFLINE")]), timedOut: false))
        #expect(!offline.repeats(locked.failure, from: now, now: now + 300))
        let complete = try #require(RefreshNotice(report: summary([("Music", nil)]), timedOut: false))
        #expect(!complete.repeats(complete.failure, from: now, now: now + 300))
    }

    @Test
    func resultsAreOnUnlessTurnedOff() throws {
        func status(_ extra: String) throws -> DaemonStatusSnapshot {
            try JSONDecoder().decode(DaemonStatusSnapshot.self, from: Data("""
            {"auto_refresh_enabled":true,"refresh_window_hours":120,"due_connected_count":0,"devices":[],"managed_apps":[]\(extra)}
            """.utf8))
        }
        #expect(try status("").announcesResults)
        #expect(try !status(#","refresh_results_enabled":false"#).announcesResults)
        #expect(try JSONDecoder().decode(AppSettingsDTO.self, from: Data("{}".utf8)).refreshResultsEnabled)
    }
}
