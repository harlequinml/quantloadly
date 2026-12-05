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
            return "\(removed) of \(total) extensions excluded"
        }
        return "\(total) extensions included"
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

    private var runtimeSubtitle: String {
        if !vm.hookingRuntimePath.isEmpty {
            let name = URL(fileURLWithPath: vm.hookingRuntimePath).lastPathComponent
            return "Using \(name)"
        }
        return "Hooking library bundled when a tweak depends on Substrate"
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            metadataRows
            QLSettingsDivider()
            flagRows
            QLSettingsDivider()
            editorRows
            QLSettingsDivider()
            tweakRows
        }
        .sheet(isPresented: $showPluginsSheet) { pluginsSheet }
        .sheet(isPresented: $showPlistEditor) { plistEditorSheet }
    }

    private var metadataRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow("App name") {
                TextField("Keep original", text: $vm.customName)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 210)
            }
            QLSettingsDivider()
            QLSettingsRow("Version") {
                TextField("Keep original", text: $vm.customVersion)
                    .textFieldStyle(.roundedBorder)
                    .monospacedDigit()
                    .frame(width: 210)
            }
            QLSettingsDivider()
            QLSettingsRow("Bundle ID") {
                TextField("Auto (team-scoped)", text: $vm.customBundleId)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.callout, design: .monospaced))
                    .frame(width: 210)
            }
        }
    }

    private var flagRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(
                "Enable file sharing",
                subtitle: "Expose app Documents folder in Finder"
            ) {
                Toggle("", isOn: $vm.enableFileSharing)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            QLSettingsRow(
                "Remove device limitations",
                subtitle: "Clear UISupportedDevices restrictions"
            ) {
                Toggle("", isOn: $vm.removeDeviceLimitations)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            QLSettingsRow(
                "Support older iOS (7+)",
                subtitle: "Lower MinimumOSVersion compatibility"
            ) {
                Toggle("", isOn: $vm.supportOlderIOS)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
        }
    }

    private var editorRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow("App extensions (PlugIns)", subtitle: pluginsSubtitle) {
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
            QLSettingsRow("Tweak runtime", subtitle: runtimeSubtitle) {
                HStack(spacing: QLSpacing.sm) {
                    Picker("Runtime", selection: $vm.hookingRuntime) {
                        Text("ElleKit (Default)").tag("ElleKit")
                        Text("Substitute").tag("Substitute")
                        Text("Cydia Substrate").tag("CydiaSubstrate")
                    }
                    .labelsHidden()
                    .fixedSize()

                    Button {
                        pickRuntimeDylib()
                    } label: {
                        HStack(spacing: 4) {
                            QLIconView(.folder, size: 12)
                            Text("Choose…")
                        }
                    }

                    if !vm.hookingRuntimePath.isEmpty {
                        Button {
                            vm.setHookingRuntimePath("")
                        } label: {
                            QLIconView(.close, size: 11)
                                .foregroundStyle(.secondary)
                                .padding(4)
                        }
                        .buttonStyle(.borderless)
                        .help("Clear custom runtime .dylib")
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow("Injected tweaks", subtitle: tweaksSubtitle) {
                Button {
                    pickTweakFile()
                } label: {
                    HStack(spacing: 4) {
                        QLIconView(.plus, size: 12)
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
            QLIconView(.file, size: 13)
                .foregroundStyle(.secondary)
            Text(URL(fileURLWithPath: path).lastPathComponent)
                .font(.system(size: 12, weight: .regular, design: .monospaced))
                .lineLimit(1)
            Spacer()
            Button(role: .destructive) {
                vm.tweakPaths.removeAll { $0 == path }
            } label: {
                QLIconView(.trash, size: 12)
                    .foregroundStyle(.secondary)
                    .padding(4)
            }
            .buttonStyle(.borderless)
            .help("Remove tweak")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, QLSpacing.sm)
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
