import Foundation

/// User-facing text for the daemon's stable job stage names.
///
/// Progress messages from the daemon are English diagnostics; the app shows
/// these localized descriptions and keeps the daemon's text in the log.
public enum QLStageText {
    private static let activities: [String: String] = [
        "queued": String(localized: "Waiting to start…"),
        "connecting": String(localized: "Checking the device connection…"),
        "unpacking": String(localized: "Unpacking the app…"),
        "patching": String(localized: "Applying modifications…"),
        "authenticating": String(localized: "Connecting to Apple…"),
        "provisioning": String(localized: "Preparing App IDs and profiles…"),
        "signing": String(localized: "Signing the app…"),
        "packing": String(localized: "Packing the app…"),
        "uploading": String(localized: "Sending the app to the device…"),
        "installing": String(localized: "Installing on the device…"),
        "exporting": String(localized: "Exporting the app…"),
        "refreshing": String(localized: "Refreshing apps…"),
        "running": String(localized: "Working…"),
    ]

    private static let outcomes: [String: String] = [
        "completed": String(localized: "The job finished."),
        "installed_with_warning": String(
            localized: "The app was installed, but Quantloadly could not save everything it needs for Auto-Refresh."
        ),
        "refresh_incomplete": String(localized: "Some apps were not refreshed."),
        "outcome_unknown": String(
            localized: "The installation result is unknown. Check the app on the device before trying again."
        ),
        "interrupted": String(localized: "The job was interrupted before it finished."),
        "cancelled": String(localized: "The job was cancelled."),
    ]

    /// What the job is doing in `stage`, or `nil` for an unknown stage.
    public static func activity(for stage: String) -> String? {
        activities[stage]
    }

    /// How a finished job ended, or `nil` for an unknown stage.
    public static func outcome(for stage: String) -> String? {
        outcomes[stage]
    }

    /// The localized outcome followed by the daemon's diagnostic text.
    public static func describeOutcome(stage: String, detail: String) -> String {
        let detail = detail.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let summary = outcome(for: stage) else { return detail }
        guard !detail.isEmpty else { return summary }
        return String(localized: "\(summary)\nDetails: \(refreshSummary(in: detail) ?? detail)")
    }

    /// The daemon's "Refreshed 1 · Failed 0 · Skipped 2" line in the app's language.
    public static func refreshSummary(in detail: String) -> String? {
        guard detail.hasPrefix("Refreshed ") else { return nil }
        let counts = detail.split(separator: " ").compactMap { Int($0) }
        guard counts.count == 3 else { return nil }
        return String(localized: "Refreshed \(counts[0]) · Failed \(counts[1]) · Skipped \(counts[2])")
    }
}
