import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct AdvancedOptionsView: View {
    @Bindable var vm: AppViewModel
    @State var showPluginsSheet = false
    @State var showPlistEditor = false

    public init(vm: AppViewModel) {
        self.vm = vm
    }

    private var pluginsSubtitle: String {
        let total = vm.preflight?.plugins.count ?? 0
        let removed = vm.removedPluginPaths.count
        if total == 0 {
            return "Load an .ipa with extensions to configure"
        }
        if removed > 0 {
            return "\(removed) of \(total) \(total == 1 ? "extension" : "extensions") excluded"
        }
        return total == 1 ? "1 extension included" : "\(total) extensions included"
    }

    private var plistSubtitle: String {
        let count = vm.infoPlistEntries.count
        if count == 0 {
            return "Add or override keys in Info.plist"
        }
        return count == 1 ? "1 field modified" : "\(count) fields modified"
    }

    private var tweaksSubtitle: String {
        let count = vm.tweakPaths.count
        if count == 0 {
            return "No .dylib or .deb libraries added"
        }
        return count == 1 ? "1 tweak queued for injection" : "\(count) tweaks queued for injection"
    }

    private var customRuntimeSubtitle: String {
        if !vm.hookingRuntimePath.isEmpty {
            return vm.isPrivacyMode
                ? "Using \(vm.redactPath(vm.hookingRuntimePath))"
                : "Using \(URL(fileURLWithPath: vm.hookingRuntimePath).lastPathComponent)"
        }
        return "Optional local .dylib override"
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            sectionSubheader("Metadata")
            metadataRows
            QLSettingsDivider()
            sectionSubheader("Compatibility")
            flagRows
            QLSettingsDivider()
            sectionSubheader("Bundle")
            editorRows
            QLSettingsDivider()
            sectionSubheader("Tweaks")
            tweakRows
        }
        .sheet(isPresented: $showPluginsSheet) { pluginsSheet }
        .sheet(isPresented: $showPlistEditor) { plistEditorSheet }
    }

    private func sectionSubheader(_ title: String) -> some View {
        Text(title)
            .font(QLType.meta)
            .foregroundStyle(.secondary)
            .padding(.horizontal, QLSpacing.lg)
            .padding(.top, QLSpacing.md)
            .padding(.bottom, QLSpacing.xs)
    }

    private var metadataRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow("App name") {
                TextField("Keep original", text: $vm.customName)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: QLControlWidth.standard)
            }
            QLSettingsDivider()
            QLSettingsRow("Version") {
                TextField("Keep original", text: $vm.customVersion)
                    .textFieldStyle(.roundedBorder)
                    .monospacedDigit()
                    .frame(width: QLControlWidth.standard)
            }
            QLSettingsDivider()
            QLSettingsRow("Bundle ID") {
                TextField("Auto (team-scoped)", text: $vm.customBundleId)
                    .textFieldStyle(.roundedBorder)
                    .font(QLType.captionMono)
                    .frame(width: QLControlWidth.standard)
            }
        }
    }

    private var flagRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(
                "Enable file sharing",
                subtitle: "Expose app Documents folder in Finder"
            ) {
                Toggle("Enable file sharing", isOn: $vm.enableFileSharing)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            QLSettingsRow(
                "Remove device limitations",
                subtitle: "Clear UISupportedDevices restrictions"
            ) {
                Toggle("Remove device limitations", isOn: $vm.removeDeviceLimitations)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            QLSettingsRow(
                "Support older iOS (7+)",
                subtitle: "Lower MinimumOSVersion compatibility"
            ) {
                Toggle("Support older iOS (7+)", isOn: $vm.supportOlderIOS)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
        }
    }

    private var editorRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow("App extensions", subtitle: pluginsSubtitle) {
                Button("Configure…") {
                    showPluginsSheet = true
                }
                .disabled(vm.preflight?.plugins.isEmpty ?? true)
            }
            QLSettingsDivider()
            QLSettingsRow("Info.plist overrides", subtitle: plistSubtitle) {
                Button("Edit…") {
                    showPlistEditor = true
                }
            }
        }
    }

    private var tweakRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(
                "Tweak runtime",
                subtitle: "Hooking library bundled when a tweak depends on Substrate"
            ) {
                Picker("Tweak runtime", selection: $vm.hookingRuntime) {
                    Text("ElleKit (Default)").tag("ElleKit")
                    Text("Substitute").tag("Substitute")
                    Text("Cydia Substrate").tag("CydiaSubstrate")
                }
                .pickerStyle(.menu)
                .labelsHidden()
                .fixedSize(horizontal: true, vertical: false)
            }

            QLSettingsDivider()

            QLSettingsRow("Custom runtime", subtitle: customRuntimeSubtitle) {
                HStack(spacing: QLSpacing.sm) {
                    if !vm.hookingRuntimePath.isEmpty {
                        QLIconButton(icon: .close, help: "Clear custom runtime .dylib") {
                            vm.setHookingRuntimePath("")
                        }
                    }
                    Button("Choose…") {
                        pickRuntimeDylib()
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow("Injected tweaks", subtitle: tweaksSubtitle) {
                Button {
                    pickTweakFile()
                } label: {
                    HStack(spacing: QLSpacing.xs) {
                        QLIconView(.plus, size: QLIconSize.micro)
                        Text("Add tweak…")
                    }
                }
            }

            ForEach(vm.tweakPaths, id: \.self) { path in
                QLSettingsDivider()
                tweakPathRow(path)
            }
        }
    }

    private func tweakPathRow(_ path: String) -> some View {
        HStack(spacing: QLSpacing.sm) {
            QLIconView(.file, size: QLIconSize.regular)
                .foregroundStyle(.secondary)
            Text(vm.isPrivacyMode ? vm.redactPath(path) : URL(fileURLWithPath: path).lastPathComponent)
                .font(QLType.captionMono)
                .lineLimit(1)
            Spacer()
            QLIconButton(icon: .trash, isDestructive: true, help: "Remove tweak") {
                vm.tweakPaths.removeAll { $0 == path }
            }
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.sm)
        .frame(minHeight: 44)
    }

    private func pickTweakFile() {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = true
        let types = ["dylib", "deb"].compactMap { UTType(filenameExtension: $0) }
        if !types.isEmpty {
            panel.allowedContentTypes = types
        }
        if panel.runModal() == .OK {
            for url in panel.urls where !vm.tweakPaths.contains(url.path) {
                vm.tweakPaths.append(url.path)
            }
        }
    }

    private func pickRuntimeDylib() {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        if let dylib = UTType(filenameExtension: "dylib") {
            panel.allowedContentTypes = [dylib]
        }
        if panel.runModal() == .OK, let url = panel.url {
            vm.setHookingRuntimePath(url.path)
        }
    }
}
