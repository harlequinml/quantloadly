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
            HStack(spacing: QLSpacing.sm) {
                QLStatusDot(active: vm.activeJobId != nil, size: 6)
                Text("Console")
                    .font(.system(size: 12, weight: .medium))
                Text(filteredLogs.count == 1 ? "1 line" : "\(filteredLogs.count) lines")
                    .font(.system(size: 11, weight: .regular, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                TextField("Filter", text: $filterText)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .frame(maxWidth: 200)
                Spacer()
                Button("Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(filteredLogs.joined(separator: "\n"), forType: .string)
                }
                .controlSize(.small)
                Button("Clear") {
                    vm.installLogs.removeAll()
                }
                .controlSize(.small)
            }
            .padding(.horizontal, QLSpacing.lg)
            .padding(.vertical, QLSpacing.sm)
            .background(isFullPane ? Color.clear : QLPalette.cardSurface(for: colorScheme))

            Divider()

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
                    .padding(.horizontal, QLSpacing.lg)
                    .padding(.vertical, QLSpacing.sm)
                }
                .scrollDisabled(vm.activeJobId != nil)
                .onAppear {
                    proxy.scrollTo("log-bottom", anchor: .bottom)
                }
                .onChange(of: vm.installLogs.count) { _, _ in
                    if vm.activeJobId != nil {
                        proxy.scrollTo("log-bottom", anchor: .bottom)
                    }
                }
                .onChange(of: vm.activeJobId) { _, _ in
                    proxy.scrollTo("log-bottom", anchor: .bottom)
                }
            }
        }
    }
}
