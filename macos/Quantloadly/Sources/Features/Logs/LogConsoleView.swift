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
        let lines = vm.visibleInstallLogs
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
                GeometryReader { area in
                    consoleContent
                        .frame(width: area.size.width, height: area.size.height)
                }
                .qlCard(padding: 0, radius: QLRadius.card)
                .padding(QLSpacing.xl)
            } else {
                consoleContent
            }
        }
    }

    private var consoleContent: some View {
        let lines = filteredLogs
        return VStack(spacing: 0) {
            consoleHeader(lines: lines)
                .fixedSize(horizontal: false, vertical: true)
            QLHairline()
            consoleBody(lines: lines)
        }
    }

    private func consoleHeader(lines: [String]) -> some View {
        HStack(spacing: QLSpacing.sm) {
            QLStatusDot(active: vm.activeJobId != nil)
            if !isFullPane {
                Text("Console")
                    .font(QLType.captionMedium)
            }
            Text(lines.count == 1 ? "1 line" : "\(lines.count) lines")
                .font(QLType.mono)
                .monospacedDigit()
                .foregroundStyle(.secondary)
            filterField
            Spacer()
            Button {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(filteredLogs.joined(separator: "\n"), forType: .string)
            } label: {
                HStack(spacing: QLSpacing.xs) {
                    QLIconView(.copy, size: QLIconSize.micro)
                    Text("Copy")
                }
            }
            .controlSize(.small)
            .disabled(lines.isEmpty)

            Button("Export…") { vm.exportDiagnostics() }
                .controlSize(.small)
                .help("Export masked diagnostics")
            Button {
                vm.installLogs.removeAll()
            } label: {
                HStack(spacing: QLSpacing.xs) {
                    QLIconView(.trash, size: QLIconSize.micro)
                    Text("Clear")
                }
            }
            .controlSize(.small)
            .disabled(vm.installLogs.isEmpty)
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.sm)
        .background(isFullPane ? Color.clear : QLPalette.cardSurface(for: colorScheme))
    }

    private var filterField: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        return HStack(spacing: QLSpacing.sm) {
            QLIconView(.search, size: QLIconSize.micro)
                .foregroundStyle(.secondary)
            TextField("Filter logs", text: $filterText)
                .textFieldStyle(.plain)
                .font(QLType.caption)
            if !filterText.isEmpty {
                QLIconButton(icon: .close, dimension: 20, help: String(localized: "Clear filter")) {
                    filterText = ""
                }
            }
        }
        .padding(.horizontal, QLSpacing.sm)
        .padding(.vertical, QLSpacing.xs)
        .frame(maxWidth: isFullPane ? QLControlWidth.standard : QLControlWidth.compact)
        .background(QLPalette.raisedSurface(for: colorScheme), in: shape)
        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
    }

    @ViewBuilder
    private func consoleBody(lines: [String]) -> some View {
        if lines.isEmpty {
            if isFullPane {
                QLPlaceholder(
                    symbol: vm.installLogs.isEmpty ? "terminal" : "magnifyingglass",
                    title: vm.installLogs.isEmpty ? String(localized: "No log entries yet") : String(localized: "No matching log entries"),
                    detail: vm.installLogs.isEmpty
                        ? String(localized: "Open an IPA to see inspection, signing and installation details.")
                        : String(localized: "Try a different filter or clear the search field.")
                )
                .frame(maxHeight: .infinity)
            } else {
                Text(vm.installLogs.isEmpty ? "No log entries yet" : "No matching log entries")
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 2) {
                        ForEach(lines.indices, id: \.self) { index in
                            let line = lines[index]
                            Text(line)
                                .font(.system(.callout, design: .monospaced))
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
