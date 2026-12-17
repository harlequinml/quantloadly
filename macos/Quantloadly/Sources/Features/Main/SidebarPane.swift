import SwiftUI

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
