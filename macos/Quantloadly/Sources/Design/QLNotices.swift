import AppKit
import SwiftUI

public struct QLInlineNotice<Trailing: View>: View {
    @Environment(\.colorScheme) private var colorScheme
    let icon: QLIcon
    let tone: QLTone
    let title: String?
    let message: String
    let messageLineLimit: Int?
    let onDismiss: (() -> Void)?
    let trailing: Trailing

    public init(
        icon: QLIcon,
        tone: QLTone = .neutral,
        title: String? = nil,
        message: String,
        messageLineLimit: Int? = nil,
        onDismiss: (() -> Void)? = nil,
        @ViewBuilder trailing: () -> Trailing
    ) {
        self.icon = icon; self.tone = tone; self.title = title
        self.message = message; self.onDismiss = onDismiss; self.trailing = trailing()
        self.messageLineLimit = messageLineLimit
    }

    public init(
        icon: QLIcon,
        tone: QLTone = .neutral,
        title: String? = nil,
        message: String,
        onDismiss: (() -> Void)? = nil
    ) where Trailing == EmptyView {
        self.init(icon: icon, tone: tone, title: title, message: message, onDismiss: onDismiss) {
            EmptyView()
        }
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        let accent = tone == .neutral ? Color.secondary : QLPalette.toneColor(tone, for: colorScheme)

        HStack(alignment: .center, spacing: QLSpacing.sm) {
            QLIconView(icon, size: QLIconSize.regular)
                .foregroundStyle(accent)
            VStack(alignment: .leading, spacing: 2) {
                if let title, !title.isEmpty {
                    Text(verbatim: title)
                        .font(QLType.caption.weight(.semibold))
                        .fixedSize(horizontal: false, vertical: true)
                }
                Text(message)
                    .font(QLType.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(messageLineLimit)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: QLSpacing.sm)
            trailing
            if let onDismiss {
                QLIconButton(icon: .close, help: String(localized: "Dismiss"), action: onDismiss)
            }
        }
        .padding(.horizontal, QLSpacing.md)
        .padding(.vertical, QLSpacing.md)
        .background(QLPalette.raisedSurface(for: colorScheme), in: shape)
        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
    }
}

/// The notices above the content of the main window.
struct QLNoticeStrip<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: QLSpacing.sm) { content }
                .frame(maxWidth: 700)
                .padding(.horizontal, QLSpacing.xl)
                .padding(.top, QLSpacing.md)
                .padding(.bottom, QLSpacing.sm)
                // The split view asks for the smallest height at zero width. Text wrapped that
                // tightly is taller than the window and pushes the bottom bar out of it.
                .frame(minWidth: 500, maxWidth: .infinity)

            QLHairline()
        }
        .background(.bar)
    }
}

struct QLFinishedJobNotice: View {
    let job: FinishedJob
    let message: String
    let onDismiss: () -> Void

    var body: some View {
        QLInlineNotice(
            icon: job.succeeded ? .success : .console,
            tone: job.succeeded ? .positive : .neutral,
            title: job.title,
            message: message,
            onDismiss: onDismiss,
            trailing: {
                if let file = job.file {
                    Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([file]) }
                        .controlSize(.small)
                }
            }
        )
    }
}

public struct QLRecoveryNoticeBar: View {
    @Bindable var vm: AppViewModel
    let checkLabel: String
    let onChecked: (() -> Void)?

    public init(
        vm: AppViewModel,
        checkLabel: String = String(localized: "Check installation"),
        onChecked: (() -> Void)? = nil
    ) {
        self.vm = vm
        self.checkLabel = checkLabel
        self.onChecked = onChecked
    }

    public var body: some View {
        let message = vm.recoveryJobId != nil
            ? String(localized: "Connection to the active daemon job was interrupted")
            : String(localized: "Verify whether the app finished installing on your device")
        QLInlineNotice(icon: .refresh, tone: .warning, message: message) {
            HStack(spacing: QLSpacing.sm) {
                if vm.recoveryJobId != nil {
                    Button("Reconnect to job", action: vm.reconnectToJob)
                        .controlSize(.small)
                }
                if vm.canCheckInstallation {
                    Button(checkLabel) {
                        Task {
                            await vm.verifyInstallationOnDevice()
                            onChecked?()
                        }
                    }
                    .controlSize(.small)
                }
            }
        }
    }
}

public struct QLPipelineStrip: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let stages: [String]
    let stage: String
    let percent: Int
    let onCancel: () -> Void

    public init(stages: [String], stage: String, percent: Int, onCancel: @escaping () -> Void) {
        self.stages = stages
        self.stage = stage
        self.percent = percent
        self.onCancel = onCancel
    }

    public var body: some View {
        let currentIdx = stages.firstIndex(of: stage.lowercased()) ?? 0
        let accent = QLPalette.accent(for: colorScheme)
        HStack(spacing: QLSpacing.md) {
            HStack(spacing: QLSpacing.xs) {
                ForEach(0..<stages.count, id: \.self) { idx in
                    let isDone = idx < currentIdx
                    let isActive = idx == currentIdx
                    let fill: Color = {
                        if isActive {
                            return accent
                        }
                        if isDone {
                            return accent.opacity(0.45)
                        }
                        return QLPalette.trackSurface(for: colorScheme)
                    }()
                    RoundedRectangle(cornerRadius: 2, style: .continuous)
                        .fill(fill)
                        .frame(width: 16, height: 4)
                        .help(NSLocalizedString(stages[idx], comment: ""))
                }
            }
            .accessibilityHidden(true)
            .animation(reduceMotion ? nil : QLMotion.quick, value: currentIdx)

            Text("\(NSLocalizedString(stage, comment: "")) \(percent)%")
                .accessibilityLabel(Text(LocalizedStringKey(stage)))
                .accessibilityValue(Text("\(percent)%"))
                .font(QLType.mono)
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)

            Button("Cancel", action: onCancel)
                .fixedSize(horizontal: true, vertical: false)
        }
    }
}
