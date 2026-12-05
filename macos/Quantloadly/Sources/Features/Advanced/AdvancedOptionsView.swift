import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct AdvancedOptionsView: View {
    @Bindable var vm: AppViewModel
    @State private var showPluginsSheet = false
    @State private var showPlistEditor = false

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
            return "\(removed) of \(total) extensions marked for removal"
        }
        return "\(total) extensions available to remove"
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
                    .frame(width: 240)
            }
            QLSettingsDivider()
            QLSettingsRow("Version") {
                TextField("Keep original", text: $vm.customVersion)
                    .textFieldStyle(.roundedBorder)
                    .monospacedDigit()
                    .frame(width: 240)
            }
            QLSettingsDivider()
            QLSettingsRow("Bundle ID") {
                TextField("Auto (team-scoped)", text: $vm.customBundleId)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.callout, design: .monospaced))
                    .frame(width: 240)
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

    private var runtimeSubtitle: String {
        if !vm.hookingRuntimePath.isEmpty {
            let name = URL(fileURLWithPath: vm.hookingRuntimePath).lastPathComponent
            return "Using \(name)"
        }
        return "Hooking library bundled when a tweak depends on Substrate"
    }

    private var tweakRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(
                "Tweak runtime",
                subtitle: runtimeSubtitle
            ) {
                HStack(spacing: QLSpacing.sm) {
                    Picker("Runtime", selection: $vm.hookingRuntime) {
                        Text("ElleKit (Default)").tag("ElleKit")
                        Text("Substitute").tag("Substitute")
                        Text("Cydia Substrate").tag("CydiaSubstrate")
                    }
                    .labelsHidden()
                    .fixedSize()
                    Button("Choose .dylib…") {
                        pickRuntimeDylib()
                    }
                    if !vm.hookingRuntimePath.isEmpty {
                        Button {
                            vm.setHookingRuntimePath("")
                        } label: {
                            Image(systemName: "xmark")
                                .font(.caption)
                                .foregroundStyle(.secondary)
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
                    Label("Add tweak…", systemImage: "plus")
                }
            }
            ForEach(vm.tweakPaths, id: \.self) { path in
                QLSettingsDivider()
                HStack(spacing: QLSpacing.sm) {
                    Image(systemName: "doc")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(URL(fileURLWithPath: path).lastPathComponent)
                        .font(.system(size: 12, weight: .regular, design: .monospaced))
                        .lineLimit(1)
                    Spacer()
                    Button(role: .destructive) {
                        vm.tweakPaths.removeAll { $0 == path }
                    } label: {
                        Image(systemName: "trash")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.borderless)
                    .help("Remove tweak")
                }
                .padding(.horizontal, QLSpacing.lg)
                .padding(.vertical, QLSpacing.sm)
            }
        }
    }

    private var pluginsSheet: some View {
        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("App extensions (PlugIns)")
                        .font(.system(size: 15, weight: .semibold))
                    Text("Removing extensions saves \(QLFormat.appIDs(vm.removedPluginPaths.count))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button("Remove all") {
                    for p in vm.preflight?.plugins ?? [] {
                        vm.removedPluginPaths.insert(p.relativePath)
                    }
                }
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.lg)

            Divider()

            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    let plugins = vm.preflight?.plugins ?? []
                    ForEach(Array(plugins.enumerated()), id: \.element.id) { idx, plugin in
                        if idx > 0 { QLSettingsDivider() }
                        QLSettingsRow(plugin.name, subtitle: plugin.bundleId) {
                            Toggle("", isOn: Binding(
                                get: { vm.removedPluginPaths.contains(plugin.relativePath) },
                                set: { remove in
                                    if remove {
                                        vm.removedPluginPaths.insert(plugin.relativePath)
                                    } else {
                                        vm.removedPluginPaths.remove(plugin.relativePath)
                                    }
                                }
                            ))
                            .toggleStyle(.switch)
                            .labelsHidden()
                        }
                    }
                }
                .qlCard(padding: 0, radius: QLRadius.card)
                .padding(QLSpacing.xl)
            }

            Divider()

            HStack {
                Spacer()
                Button("Done") { showPluginsSheet = false }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.borderedProminent)
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.md)
        }
        .frame(width: 480, height: 380)
    }

    private var plistEditorSheet: some View {
        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Info.plist overrides")
                        .font(.system(size: 15, weight: .semibold))
                    Text("Add or replace keys before signing")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button {
                    vm.infoPlistEntries.append(InfoPlistEntry(key: "", valueType: "String", value: ""))
                } label: {
                    Label("Add field", systemImage: "plus")
                }
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.lg)

            Divider()

            ScrollView {
                if vm.infoPlistEntries.isEmpty {
                    Text("No custom Info.plist fields added")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 48)
                } else {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array($vm.infoPlistEntries.enumerated()), id: \.element.id) { idx, $entry in
                            if idx > 0 { QLSettingsDivider() }
                            HStack(spacing: QLSpacing.sm) {
                                TextField("Key", text: $entry.key)
                                    .textFieldStyle(.roundedBorder)
                                    .font(.system(.callout, design: .monospaced))
                                Picker("", selection: $entry.valueType) {
                                    Text("String").tag("String")
                                    Text("Bool").tag("Bool")
                                    Text("Int").tag("Int")
                                }
                                .labelsHidden()
                                .frame(width: 88)
                                TextField("Value", text: $entry.value)
                                    .textFieldStyle(.roundedBorder)
                                    .font(.system(.callout, design: .monospaced))
                                Button(role: .destructive) {
                                    vm.infoPlistEntries.removeAll { $0.id == entry.id }
                                } label: {
                                    Image(systemName: "trash")
                                        .foregroundStyle(.secondary)
                                }
                                .buttonStyle(.borderless)
                            }
                            .padding(.horizontal, QLSpacing.lg)
                            .padding(.vertical, QLSpacing.sm)
                        }
                    }
                    .qlCard(padding: 0, radius: QLRadius.card)
                    .padding(QLSpacing.xl)
                }
            }

            Divider()

            HStack {
                Spacer()
                Button("Done") { showPlistEditor = false }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.borderedProminent)
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.md)
        }
        .frame(width: 560, height: 380)
    }

    private func pickTweakFile() {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = true
        if panel.runModal() == .OK {
            for url in panel.urls {
                vm.tweakPaths.append(url.path)
            }
        }
    }

    private func pickRuntimeDylib() {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            vm.setHookingRuntimePath(url.path)
        }
    }
}
