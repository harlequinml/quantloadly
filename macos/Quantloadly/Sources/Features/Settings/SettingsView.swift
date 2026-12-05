import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct SettingsView: View {
    @Environment(\.colorScheme) var colorScheme
    @Bindable var vm: AppViewModel
    public let isEmbedded: Bool
    @State var agentStatus = LaunchAgentManager.currentStatus()
    @State var helperStatus = LaunchAgentManager.helperStatus()
    @State var agentFeedback: String?
    @State var anisetteCheckResult: String?
    @State var isCheckingAnisette = false
    @State var isUpdatingAgent = false
    @State var showCustomCerts = false

    public init(vm: AppViewModel, isEmbedded: Bool = false) {
        self.vm = vm
        self.isEmbedded = isEmbedded
    }

    public var body: some View {
        Group {
            if isEmbedded {
                settingsScrollView
            } else {
                settingsScrollView
                    .safeAreaInset(edge: .top, spacing: 0) {
                        headerBar
                            .background(.bar)
                    }
            }
        }
        .frame(
            minWidth: isEmbedded ? nil : 540,
            idealWidth: isEmbedded ? nil : 600,
            minHeight: isEmbedded ? nil : 500,
            idealHeight: isEmbedded ? nil : 620
        )
        .onAppear {
            refreshAgentStatus()
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            refreshAgentStatus()
        }
    }

    private var settingsScrollView: some View {
        ScrollView {
            QLSettingsContainer {
                signingSection
                anisetteSection
                autoRefreshSection
                uploadsSection
                backgroundServicesSection
            }
        }
        .qlTopProgressiveBlur()
    }

    private var headerBar: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text("Settings")
                    .font(.system(size: 16, weight: .semibold))
                Text("Signing defaults, Anisette, uploads, and background services")
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
        .padding(.horizontal, QLSpacing.xl)
        .padding(.vertical, QLSpacing.lg)
    }

    var selectedAnisetteTestURL: String {
        switch vm.settings.anisetteMode {
        case "sidestore":
            return "https://new.ani.sidestore.io"
        case "jkcoxson":
            return "https://mac-ani.jkcoxson.com"
        case "iloader":
            return "https://ani.iloader.app"
        default:
            return vm.settings.remoteServers.first ?? "https://new.ani.sidestore.io"
        }
    }

    func settingsBinding<Value>(_ keyPath: WritableKeyPath<AppSettingsDTO, Value>) -> Binding<Value> {
        Binding(
            get: { vm.settings[keyPath: keyPath] },
            set: { newValue in
                vm.settings[keyPath: keyPath] = newValue
                Task { await vm.saveSettings() }
            }
        )
    }

    func refreshAgentStatus() {
        agentStatus = LaunchAgentManager.currentStatus()
        helperStatus = LaunchAgentManager.helperStatus()
    }

    func updateLaunchAgents(register: Bool) {
        guard !isUpdatingAgent else { return }
        isUpdatingAgent = true
        Task {
            let outcome = await Task.detached(priority: .userInitiated) {
                let feedback: String
                do {
                    if register {
                        try LaunchAgentManager.register()
                        feedback = "Registered in Login Items"
                    } else {
                        try LaunchAgentManager.unregister()
                        feedback = "Background agents unregistered"
                    }
                } catch {
                    feedback = error.localizedDescription
                }
                let nextStatus = LaunchAgentManager.status()
                return (feedback, nextStatus.agent, nextStatus.helper)
            }.value
            agentFeedback = outcome.0
            agentStatus = outcome.1
            helperStatus = outcome.2
            isUpdatingAgent = false
        }
    }

    func pickFile(extensions: [String], onSelect: (String) -> Void) {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        let types = extensions.compactMap { UTType(filenameExtension: $0) }
        if !types.isEmpty {
            panel.allowedContentTypes = types
        }
        if panel.runModal() == .OK, let url = panel.url {
            onSelect(url.path)
        }
    }

    var backgroundServicesSection: some View {
        QLSettingsSection(
            "Background Services",
            footer: "Background services run as macOS Login Items so Auto-Refresh starts automatically after reboot or logout."
        ) {
            QLSettingsRow("Socket agent", subtitle: agentStatus.detail) {
                serviceStatusIndicator(status: agentStatus, inactiveLabel: "Fallback")
            }

            QLSettingsDivider()

            QLSettingsRow("Auto-Refresh helper", subtitle: helperStatus.detail) {
                serviceStatusIndicator(status: helperStatus, inactiveLabel: "Inactive")
            }

            QLSettingsDivider()

            QLSettingsRow(
                "Login items",
                subtitle: agentFeedback ?? "Start background services automatically at login"
            ) {
                HStack(spacing: QLSpacing.sm) {
                    if isUpdatingAgent {
                        ProgressView().controlSize(.small)
                    }
                    Button("Register") {
                        updateLaunchAgents(register: true)
                    }
                    .disabled(isUpdatingAgent)
                    Button("Unregister") {
                        updateLaunchAgents(register: false)
                    }
                    .disabled(isUpdatingAgent)
                }
            }
        }
    }

    private func serviceStatusIndicator(status: LaunchAgentStatus, inactiveLabel: String) -> some View {
        let label: String = {
            if status.detail.localizedCaseInsensitiveContains("approval") {
                return "Approval needed"
            }
            return status.isRegistered ? "Active" : inactiveLabel
        }()
        return HStack(spacing: 6) {
            QLStatusDot(active: status.isRegistered, size: 7)
            Text(label)
                .font(.system(size: 12, weight: .regular))
                .foregroundStyle(.secondary)
        }
    }
}
