import Foundation

/// A job that ended without an error, as described by the notice at the top of the window.
public struct FinishedJob: Equatable, Sendable {
    let title: String
    let message: String
    /// An exported package, offered for display in Finder.
    var file: URL?
    var succeeded = true
}

extension AppViewModel {
    /// What the notice says if a job started with the current selection succeeds. The
    /// daemon does not repeat these details, so they are unknown after a relaunch.
    func expectedOutcome(exportPath: String?) -> FinishedJob {
        let app = customName.isEmpty ? preflight?.displayName ?? "" : customName
        if let exportPath {
            return FinishedJob(
                title: String(localized: "Exported: \(app)"), message: exportPath, file: URL(fileURLWithPath: exportPath)
            )
        }
        if devices.first(where: { $0.udid == selectedDeviceUDID })?.connection == "local_mac" {
            return FinishedJob(
                title: String(localized: "Installed: \(app)"),
                message: String(localized: "The app is in the Applications folder.")
            )
        }
        if updateIdentity != nil {
            return FinishedJob(title: String(localized: "Updated: \(app)"), message: String(localized: "The job finished."))
        }
        return FinishedJob(
            title: String(localized: "Installed: \(app)"),
            message: String(localized: "If the app does not open, trust its developer on the device.")
                + " " + String(localized: "Open Settings › General › VPN & Device Management.")
        )
    }

    /// The notice for a finished job. `nil` for a job the user has just cancelled.
    func finishedNotice(for note: JobProgressNotification, export: URL? = nil) -> FinishedJob? {
        if let summary = QLStageText.refreshSummary(in: note.message) {
            return FinishedJob(
                title: String(localized: "Auto-Refresh"), message: summary,
                succeeded: !note.message.hasPrefix("Refreshed 0 ")
            )
        }
        let completed = note.stage == "completed"
        if completed, let submittedOutcome { return submittedOutcome }
        guard recoveryJobId != nil else { return nil }
        if let export {
            return FinishedJob(title: String(localized: "Previous job"), message: export.path, file: export)
        }
        return FinishedJob(
            title: String(localized: "Previous job"),
            message: QLStageText.describeOutcome(stage: note.stage, detail: note.message),
            succeeded: completed
        )
    }

    /// The last refresh error of a managed app. The daemon's fixed messages have a
    /// translation in the string catalog; other errors are English diagnostics.
    func refreshErrorText(_ error: String) -> String {
        redactDiagnostic(Bundle.main.localizedString(forKey: error, value: nil, table: nil))
    }
}
