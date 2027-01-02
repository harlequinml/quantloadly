import AppKit
import SwiftUI

/// The window that offers a newer version and shows the result of a check.
struct UpdateView: View {
    static let windowID = "update"

    @Environment(\.dismiss) private var dismiss
    let updates: UpdateModel
    /// A job, or a sign-in that an update would interrupt.
    let isJobRunning: Bool

    var body: some View {
        HStack(alignment: .top, spacing: QLSpacing.lg) {
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 56, height: 56)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: QLSpacing.md) {
                VStack(alignment: .leading, spacing: QLSpacing.xs) {
                    Text(verbatim: headline)
                        .font(QLType.sectionTitle)
                    if let explanation {
                        Text(verbatim: explanation)
                            .font(QLType.caption)
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
                progress
                buttons
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(QLSpacing.xl)
        .frame(width: 460)
        // macOS can restore the window without a check.
        .task { if updates.state == .idle { await updates.check() } }
    }

    private var headline: String {
        switch updates.state {
        case .idle, .checking: String(localized: "Looking for updates…")
        case .upToDate: String(localized: "Quantloadly is up to date")
        case .available(let release), .downloading(let release, _):
            String(localized: "Quantloadly \(release.version.description) is available")
        case .installing(let release): String(localized: "Installing Quantloadly \(release.version.description)…")
        case .openedInstaller: String(localized: "Finish the update in Finder")
        case .failed(_, release: nil): String(localized: "Could not look for updates")
        case .failed: String(localized: "The update was not installed")
        }
    }

    private var explanation: String? {
        let installed = updates.installedVersion?.description ?? ""
        switch updates.state {
        case .idle, .checking, .installing: return nil
        case .upToDate: return String(localized: "Version \(installed) is installed.")
        case .available:
            let text = String(localized: "Version \(installed) is installed.") + " "
                + String(localized: "Your accounts, apps and settings stay. Quantloadly opens again after the update.")
            return isJobRunning ? text + "\n" + UpdateError.jobRunning.localizedDescription : text
        case .downloading(let release, _):
            return String(localized: "Downloading \(release.size.formatted(.byteCount(style: .file)))…")
        case .openedInstaller:
            return String(
                localized: "Quit Quantloadly, then drag the new version from the opened window to Applications and replace the old one."
            )
        case .failed(let message, _): return message
        }
    }

    @ViewBuilder
    private var progress: some View {
        switch updates.state {
        case .idle, .checking, .installing:
            ProgressView().progressViewStyle(.linear)
        case .downloading(_, let fraction):
            ProgressView(value: min(max(fraction, 0), 1))
        default:
            EmptyView()
        }
    }

    private var buttons: some View {
        HStack(spacing: QLSpacing.sm) {
            if let page = release?.page {
                Link("What's new", destination: page)
                    .font(QLType.caption)
            }
            Spacer()
            switch updates.state {
            case .idle, .checking, .installing:
                EmptyView()
            case .upToDate:
                Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
            case .available(let release):
                Button("Later") { dismiss() }.keyboardShortcut(.cancelAction)
                updateButton(String(localized: "Update"), release)
            case .downloading:
                Button("Cancel") { updates.cancelDownload() }.keyboardShortcut(.cancelAction)
            case .openedInstaller:
                Button("Quit") { updates.quit() }.keyboardShortcut(.defaultAction)
            case .failed(_, let release):
                Button("Close") { dismiss() }.keyboardShortcut(.cancelAction)
                if let release {
                    updateButton(String(localized: "Try again"), release)
                } else {
                    Button("Try again") { Task { await updates.check() } }.keyboardShortcut(.defaultAction)
                }
            }
        }
    }

    private func updateButton(_ title: String, _ release: AppRelease) -> some View {
        Button(title) { updates.install(release) }
            .keyboardShortcut(.defaultAction)
            .disabled(isJobRunning)
    }

    private var release: AppRelease? {
        switch updates.state {
        case .available(let release), .downloading(let release, _), .installing(let release), .openedInstaller(let release):
            release
        case .failed(_, let release): release
        default: nil
        }
    }
}

/// Starts a check by hand. Used in the app menu and in Settings.
struct CheckForUpdatesButton: View {
    @Environment(\.openWindow) private var openWindow
    let updates: UpdateModel

    var body: some View {
        Button("Check for Updates…") {
            openWindow(id: UpdateView.windowID)
            Task { await updates.check() }
        }
    }
}

struct UpdateMenu: Commands {
    let updates: UpdateModel

    var body: some Commands {
        CommandGroup(after: .appInfo) { CheckForUpdatesButton(updates: updates) }
    }
}
