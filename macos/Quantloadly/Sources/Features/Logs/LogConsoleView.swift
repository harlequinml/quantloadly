import AppKit
import SwiftUI

public struct LogConsoleView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Bindable var vm: AppViewModel
    public let isFullPane: Bool
    @State private var filterText = ""

    public init(vm: AppViewModel, isFullPane: Bool = false) {
        self.vm = vm
        self.isFullPane = isFullPane
    }

    private var filteredLogs: [String] {
        let lines = vm.installLogs.map { vm.redactDiagnostic($0) }
        if filterText.isEmpty { return lines }
        return lines.filter { $0.localizedCaseInsensitiveContains(filterText) }
    }

    private func lineColor(for line: String) -> Color {
        if line.contains("[failed]") || line.contains("failed:") {
            return QLPalette.toneColor(.danger, for: colorScheme)
        }
        if line.contains("[completed]") {
            return QLPalette.toneColor(.positive, for: colorScheme)
        }
        return .primary
    }

    public var body: some View {
        Group {
            if isFullPane {
                consoleContent
                    .qlCard(padding: 0, radius: QLRadius.card)
                    .padding(QLSpacing.xl)
            } else {
                consoleContent
            }
        }
    }

    private var consoleContent: some View {
        VStack(spacing: 0) {
            consoleHeader
            Divider()
            consoleBody
        }
    }

    private var consoleHeader: some View {
        HStack(spacing: QLSpacing.sm) {
            QLStatusDot(active: vm.activeJobId != nil, size: 6)
            Text("Console")
                .font(.system(size: 12, weight: .semibold))
            Text(filteredLogs.count == 1 ? "1 line" : "\(filteredLogs.count) lines")
                .font(.system(size: 11, weight: .regular, design: .monospaced))
                .monospacedDigit()
                .foregroundStyle(.secondary)
            filterField
            Spacer()
            Button {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(filteredLogs.joined(separator: "\n"), forType: .string)
            } label: {
                HStack(spacing: 4) {
                    QLIconView(.copy, size: 11)
                    Text("Copy")
                }
            }
            .controlSize(.small)
            .disabled(filteredLogs.isEmpty)

            Button {
                vm.installLogs.removeAll()
            } label: {
                HStack(spacing: 4) {
                    QLIconView(.trash, size: 11)
                    Text("Clear")
                }
            }
            .controlSize(.small)
            .disabled(vm.installLogs.isEmpty)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, QLSpacing.sm)
        .background(isFullPane ? Color.clear : QLPalette.cardSurface(for: colorScheme))
    }

    private var filterField: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        return HStack(spacing: 5) {
            QLIconView(.search, size: 11)
                .foregroundStyle(.secondary)
            TextField("Filter", text: $filterText)
                .textFieldStyle(.plain)
                .font(.system(size: 11.5))
            if !filterText.isEmpty {
                Button {
                    filterText = ""
                } label: {
                    QLIconView(.close, size: 10)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.borderless)
                .help("Clear filter")
            }
        }
        .padding(.horizontal, 7)
        .padding(.vertical, 3)
        .frame(maxWidth: 196)
        .background(QLPalette.raisedSurface(for: colorScheme), in: shape)
        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
    }

    @ViewBuilder
    private var consoleBody: some View {
        if filteredLogs.isEmpty {
            VStack(spacing: QLSpacing.sm) {
                QLIconView(.console, size: 22)
                    .foregroundStyle(.secondary)
                Text(vm.installLogs.isEmpty ? "No log entries yet" : "No matching log entries")
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(QLSpacing.xl)
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 2) {
                        ForEach(Array(filteredLogs.enumerated()), id: \.offset) { _, line in
                            Text(line)
                                .font(.system(size: 11, weight: .regular, design: .monospaced))
                                .monospacedDigit()
                                .foregroundStyle(lineColor(for: line))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        Color.clear
                            .frame(height: 1)
                            .id("log-bottom")
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, QLSpacing.sm)
                }
                .onAppear {
                    proxy.scrollTo("log-bottom", anchor: .bottom)
                }
                .onChange(of: vm.installLogs.count) { _, _ in
                    proxy.scrollTo("log-bottom", anchor: .bottom)
                }
                .onChange(of: vm.activeJobId) { _, _ in
                    proxy.scrollTo("log-bottom", anchor: .bottom)
                }
            }
        }
    }
}
