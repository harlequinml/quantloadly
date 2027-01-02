import Foundation
#if SWIFT_PACKAGE
import QuantloadlyIPC
#endif

/// What a refresh did with one app. `errorCode` is `nil` after a success.
struct RefreshedApp: Decodable, Equatable, Sendable {
    let id: String
    let name: String
    let errorCode: String?
    enum CodingKeys: String, CodingKey { case id, name; case errorCode = "error_code" }
}

/// The line printed by `quantloadlyd refresh --json`: a summary, or why there is none.
struct RefreshReport: Decodable, Equatable, Sendable {
    var refreshed: Int?
    var failed: Int?
    var skipped: Int?
    var apps: [RefreshedApp]?
    var errorCode: String?
    enum CodingKeys: String, CodingKey { case refreshed, failed, skipped, apps; case errorCode = "error_code" }

    init?(output: Data) {
        guard let line = output.split(separator: UInt8(ascii: "\n")).last,
              let report = try? JSONDecoder().decode(Self.self, from: Data(line)),
              report.refreshed != nil || report.errorCode != nil else { return nil }
        self = report
    }

    /// The same job already runs elsewhere, so this run has nothing to report.
    var isBusy: Bool { errorCode == Self.busyCode }

    /// The counts for the menu.
    var summary: String? {
        guard let refreshed, let failed, let skipped else { return nil }
        return String(localized: "Refreshed \(refreshed) · Failed \(failed) · Skipped \(skipped)")
    }

    static let busyCode = "DEVICE_BUSY"
}

/// What to tell the user about a finished refresh.
struct RefreshNotice: Equatable, Sendable {
    let headline: String
    let body: String
    let failedApps: Set<String>
    /// Identifies a run that only failed. Later attempts that fail alike are not announced again.
    let failure: String?

    /// A failure is retried within minutes. Repeating it is useful only after a while.
    static let repeatInterval: TimeInterval = 24 * 3600

    /// Returns `nil` when the run has no outcome: nothing was due, another refresh was
    /// running, or the helper was asked to stop.
    /// - Parameters:
    ///   - report: `nil` when the command printed none.
    ///   - missingInputs: Apps whose saved IPA is gone.
    ///   - hidesNames: Privacy Mode is on.
    init?(report: RefreshReport?, timedOut: Bool, missingInputs: Set<String> = [], hidesNames: Bool = false) {
        guard let report, let apps = report.apps else {
            let code = timedOut ? "TIMEOUT" : report?.errorCode ?? "UNKNOWN"
            guard code != RefreshReport.busyCode, code != "JOB_CANCELLED" else { return nil }
            headline = String(localized: "Auto-Refresh failed")
            body = timedOut
                ? String(localized: "Refresh timed out. Check the app on your device.")
                : QLErrorText.summary(for: code) ?? String(localized: "Open Quantloadly for details")
            failedApps = []
            failure = code
            return
        }
        // An app that waits for another installation on its device is retried soon.
        let failures = apps.filter { $0.errorCode != nil && $0.errorCode != RefreshReport.busyCode }
        let refreshed = apps.filter { $0.errorCode == nil }.map(\.name)
        guard !refreshed.isEmpty || !failures.isEmpty else { return nil }

        func reason(_ app: RefreshedApp) -> String {
            if missingInputs.contains(app.id) {
                return String(localized: "Source IPA unavailable. Install it again in Quantloadly.")
            }
            return app.errorCode.flatMap(QLErrorText.summary) ?? String(localized: "Open Quantloadly for details")
        }
        var lines: [String] = []
        if !refreshed.isEmpty {
            let names = hidesNames ? "\(refreshed.count)" : refreshed.formatted(.list(type: .and))
            lines.append(String(localized: "Refreshed: \(names)"))
        }
        if hidesNames, !failures.isEmpty {
            lines.append(String(localized: "Not refreshed: \(failures.count)"))
        } else {
            lines += failures.map { "\($0.name): \(reason($0))" }
        }
        headline = failures.isEmpty
            ? String(localized: "Auto-Refresh completed")
            : refreshed.isEmpty
                ? String(localized: "Auto-Refresh failed")
                : String(localized: "Auto-Refresh completed with errors")
        body = lines.joined(separator: "\n")
        failedApps = Set(failures.map(\.id))
        failure = refreshed.isEmpty
            ? failures.map { "\($0.id)=\($0.errorCode ?? "")" }.sorted().joined(separator: ",")
            : nil
    }

    func repeats(_ last: String?, from date: Date?, now: Date = .now) -> Bool {
        guard let failure, let date, failure == last else { return false }
        return (0..<Self.repeatInterval).contains(now.timeIntervalSince(date))
    }
}
