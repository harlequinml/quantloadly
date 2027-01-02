import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct SettingsView: View {
    @Environment(\.colorScheme) var colorScheme
    @Environment(UpdateModel.self) var updates: UpdateModel?
    @Environment(PermissionsModel.self) var permissions: PermissionsModel?
    @Bindable var vm: AppViewModel
    public let isEmbedded: Bool
    private enum Category: Hashable { case signing, refresh, services, permissions }
    @State private var category: Category = .signing
    @State var helperRunning = false
    @State var agentStatus = LaunchAgentManager.currentStatus()
    @State var helperStatus = LaunchAgentManager.helperStatus()
    @State var agentFeedback: String?
    @State var anisetteCheckResult: AnisetteCheckResult?
    @State var isCheckingAnisette = false
    @State var isUpdatingAgent = false
    @State var showCustomCerts = false
    @State private var showCertificates = false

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
                    .navigationTitle("Settings")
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
        .sheet(isPresented: Binding(
            get: { !isEmbedded && showCertificates },
            set: { showCertificates = $0 }
        )) {
            CertificateManagementSheet(vm: vm)
        }
    }

    private var settingsScrollView: some View {
        VStack(spacing: 0) {
            Picker("Section", selection: $category) {
                Text("Signing").tag(Category.signing)
                Text("Auto-Refresh").tag(Category.refresh)
                Text("Services").tag(Category.services)
                Text("Permissions").tag(Category.permissions)
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .fixedSize()
            .padding(.top, QLSpacing.md)
            .padding(.bottom, QLSpacing.xs)

            ScrollView {
                QLSettingsContainer {
                    switch category {
                    case .signing:
                        signingSection
                        anisetteSection
                    case .refresh:
                        autoRefreshSection
                    case .services:
                        updatesSection
                        uploadsSection
                        backgroundServicesSection
                        if let url = URL(string: "https://github.com/harlequinml/quantloadly/releases") {
                            Link("View releases on GitHub", destination: url)
                        }
                    case .permissions:
                        permissionsSection
                    }
                }
            }
            .id(category)
        }
    }

    func settingsBinding<Value>(_ keyPath: WritableKeyPath<AppSettingsDTO, Value>) -> Binding<Value> {
        Binding(
            get: { vm.settings[keyPath: keyPath] },
            set: { newValue in
                vm.settings[keyPath: keyPath] = newValue
                Task {
                    let saved = await vm.saveSettings()
                    if saved && keyPath == \AppSettingsDTO.autoRefreshEnabled && vm.settings.autoRefreshEnabled {
                        DaemonLauncher.startForAutoRefresh()
                        try? await Task.sleep(for: .seconds(1))
                        refreshAgentStatus()
                    }
                }
            }
        )
    }

    /// The main window has its own sheet. Sharing one flag would open it in both windows.
    func manageCertificates() {
        if isEmbedded {
            vm.openCertificateManager()
        } else {
            showCertificates = true
            Task { await vm.loadCertificates() }
        }
    }

    func refreshAgentStatus() {
        permissions?.refresh()
        helperRunning = !DaemonLauncher.running.isEmpty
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
                        feedback = String(localized: "Registered in Login Items")
                    } else {
                        try LaunchAgentManager.unregister()
                        feedback = String(localized: "Background agents unregistered")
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
            helperRunning = !DaemonLauncher.running.isEmpty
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
            "Background services",
            footer: "Background services run as macOS Login Items so Auto-Refresh starts automatically after reboot or logout"
        ) {
            QLSettingsRow(String(localized: "Socket agent"), subtitle: agentStatus.detail) {
                serviceStatusIndicator(status: agentStatus, inactiveLabel: String(localized: "Fallback"))
            }

            QLSettingsDivider()

            QLSettingsRow(
                String(localized: "Helper process"),
                subtitle: helperRunning ? String(localized: "Running") : String(localized: "Stopped")
            ) {
                Button(helperRunning ? String(localized: "Stop helper") : String(localized: "Start helper")) {
                    if helperRunning {
                        DaemonLauncher.stop()
                    } else {
                        DaemonLauncher.ensureDaemonRunning()
                    }
                    Task {
                        try? await Task.sleep(for: .seconds(1))
                        refreshAgentStatus()
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow(String(localized: "Auto-Refresh helper"), subtitle: helperStatus.detail) {
                serviceStatusIndicator(status: helperStatus, inactiveLabel: String(localized: "Inactive"))
            }

            QLSettingsDivider()

            QLSettingsRow(
                String(localized: "Login items"),
                subtitle: agentFeedback ?? String(localized: "Start background services automatically at login")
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
                    // The service stops at once, also during an installation or a sign-in.
                    .disabled(isUpdatingAgent || vm.isUpdateUnsafe)
                }
            }
        }
    }

    private func serviceStatusIndicator(status: LaunchAgentStatus, inactiveLabel: String) -> some View {
        let label = status.requiresApproval
            ? String(localized: "Approval needed")
            : (status.isRegistered ? String(localized: "Active") : inactiveLabel)
        let tone: QLTone = status.requiresApproval ? .warning : (status.isRegistered ? .positive : .neutral)
        return HStack(spacing: QLSpacing.xs) {
            QLStatusDot(tone: tone)
            Text(label)
                .font(QLType.caption)
                .foregroundStyle(.secondary)
        }
    }
}
