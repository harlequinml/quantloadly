import SwiftUI
import UniformTypeIdentifiers

enum SidebarPane: String, CaseIterable, Identifiable, Hashable {
    case sideload, devices, settings, console
    var id: String { rawValue }
    var title: String {
        switch self {
        case .sideload: return String(localized: "Sideload")
        case .devices: return String(localized: "Apps & Devices")
        case .settings: return String(localized: "Settings")
        case .console: return String(localized: "Console")
        }
    }
    var icon: QLIcon {
        switch self {
        case .sideload: return .sideload
        case .devices: return .devices
        case .settings: return .settings
        case .console: return .console
        }
    }
}

let pipelineStages = [
    "queued", "refreshing", "unpacking", "patching", "authenticating", "provisioning",
    "signing", "packing", "uploading", "installing", "exporting"
]

struct WorkspaceCommands: FocusedValueKey {
    typealias Value = WorkspaceCommands
    let select: (SidebarPane) -> Void
    let open: () -> Void
    let refresh: () -> Void
    let toggleConsole: () -> Void
    let privacy: Binding<Bool>
}

extension FocusedValues {
    var workspaceCommands: WorkspaceCommands? {
        get { self[WorkspaceCommands.self] }
        set { self[WorkspaceCommands.self] = newValue }
    }
}

struct WorkspaceMenu: Commands {
    @FocusedValue(\.workspaceCommands) private var workspace

    var body: some Commands {
        CommandGroup(after: .newItem) {
            Button("Open IPA…") { workspace?.open() }
                .keyboardShortcut("o")
                .disabled(workspace == nil)
        }
        CommandGroup(after: .sidebar) {
            Group {
                ForEach(Array(SidebarPane.allCases.enumerated()), id: \.element) { index, pane in
                    Button(pane.title) { workspace?.select(pane) }
                        .keyboardShortcut(KeyEquivalent(Character(String(index + 1))))
                }
                Divider()
                Button("Refresh devices") { workspace?.refresh() }.keyboardShortcut("r")
                Button("Toggle Console") { workspace?.toggleConsole() }.keyboardShortcut("l")
                Toggle("Hide sensitive data", isOn: workspace?.privacy ?? .constant(false))
            }
            .disabled(workspace == nil)
        }
    }
}

enum IPAChooser {
    @MainActor static func open() -> URL? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "ipa") ?? .data]
        panel.allowsMultipleSelection = false
        return panel.runModal() == .OK ? panel.url : nil
    }
}
