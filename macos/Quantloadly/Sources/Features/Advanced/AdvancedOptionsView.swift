import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct AdvancedOptionsView: View {
    @Environment(\.colorScheme) var colorScheme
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
            return String(localized: "Load an .ipa with extensions to configure")
        }
        if removed > 0 {
            return String(localized: "Excluded extensions: \(removed) of \(total)")
        }
        return total == 1 ? String(localized: "1 extension included") : String(localized: "\(total) extensions included")
    }

    private var plistSubtitle: String {
        let count = vm.infoPlistEntries.count
        if count == 0 {
            return String(localized: "Add or override keys in Info.plist")
        }
        return count == 1 ? String(localized: "1 field modified") : String(localized: "\(count) fields modified")
    }

    private var tweaksSubtitle: String {
        let count = vm.tweakPaths.count
        if count == 0 {
            return String(localized: "No .dylib or .deb libraries added")
        }
        return count == 1 ? String(localized: "1 tweak queued for injection") : String(localized: "\(count) tweaks queued for injection")
    }

    private var customRuntimeSubtitle: String {
        if !vm.hookingRuntimePath.isEmpty {
            let file = vm.isPrivacyMode
                ? vm.redactPath(vm.hookingRuntimePath)
                : URL(fileURLWithPath: vm.hookingRuntimePath).lastPathComponent
            return String(localized: "Using \(file)")
        }
        return String(localized: "Optional local .dylib override")
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            sectionSubheader(String(localized: "Metadata"))
            metadataRows
            QLSettingsDivider()
            sectionSubheader(String(localized: "Compatibility"))
            flagRows
            QLSettingsDivider()
            sectionSubheader(String(localized: "Bundle"))
            editorRows
            QLSettingsDivider()
            sectionSubheader(String(localized: "Tweaks"))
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
            QLSettingsRow(String(localized: "App name")) {
                TextField("Keep original", text: $vm.customName)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: QLControlWidth.standard)
            }
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Version")) {
                TextField("Keep original", text: $vm.customVersion)
                    .textFieldStyle(.roundedBorder)
                    .monospacedDigit()
                    .frame(width: QLControlWidth.standard)
            }
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Bundle ID")) {
                TextField("Auto (team-scoped)", text: $vm.customBundleId)
                    .textFieldStyle(.roundedBorder)
                    .font(QLType.captionMono)
                    .frame(width: QLControlWidth.standard)
            }
            if vm.usesAppleID {
                QLSettingsDivider()
                QLSettingsRow(
                    String(localized: "App Groups"),
                    subtitle: String(localized: "Optional. Set all groups for the main App ID and extensions that used groups.")
                        + " " + String(localized: "Missing groups will be registered with Apple.")
                ) {
                    TextField("group.example.one, group.example.two", text: $vm.appGroupList)
                        .accessibilityLabel("App Groups")
                        .frame(width: QLControlWidth.standard)
                }
                if let detected = vm.preflight?.declaredAppGroups, !detected.isEmpty {
                    QLSettingsDivider()
                    QLSettingsRow(
                        String(localized: "Groups in the IPA"),
                        subtitle: String(localized: "The original signature uses these groups.")
                            + " " + String(localized: "Group IDs are unique across Apple teams, so enter IDs your team can register.")
                            + " " + String(localized: "Extensions that used groups receive the same list.")
                    ) {
                        Text(detected.joined(separator: ", "))
                            .font(QLType.captionMono)
                            .textSelection(.enabled)
                            .lineLimit(3)
                            .multilineTextAlignment(.trailing)
                            .frame(width: QLControlWidth.standard, alignment: .trailing)
                            .accessibilityLabel(String(localized: "Groups in the IPA"))
                            .accessibilityValue(detected.joined(separator: ", "))
                    }
                }
            }
        }
    }

    private var flagRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(
                String(localized: "Enable file sharing"),
                subtitle: String(localized: "Expose app Documents folder in Finder")
            ) {
                Toggle("Enable file sharing", isOn: $vm.enableFileSharing)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
            QLSettingsDivider()
            QLSettingsRow(
                String(localized: "Remove device limitations"),
                subtitle: String(localized: "Clear UISupportedDevices restrictions")
            ) {
                Toggle("Remove device limitations", isOn: $vm.removeDeviceLimitations)
                    .toggleStyle(.switch)
                    .labelsHidden()
            }
        }
    }

    private var editorRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(String(localized: "App extensions"), subtitle: pluginsSubtitle) {
                Button("Configure…") {
                    showPluginsSheet = true
                }
                .disabled(vm.preflight?.plugins.isEmpty ?? true)
            }
            QLSettingsDivider()
            QLSettingsRow(String(localized: "Info.plist overrides"), subtitle: plistSubtitle) {
                Button("Edit…") {
                    showPlistEditor = true
                }
            }
        }
    }

    private var tweakRows: some View {
        VStack(alignment: .leading, spacing: 0) {
            QLSettingsRow(
                String(localized: "Tweak runtime"),
                subtitle: String(localized: "Hooking library bundled when a tweak depends on Substrate")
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

            QLSettingsRow(String(localized: "Custom runtime"), subtitle: customRuntimeSubtitle) {
                HStack(spacing: QLSpacing.sm) {
                    if !vm.hookingRuntimePath.isEmpty {
                        QLIconButton(icon: .close, help: String(localized: "Clear custom runtime .dylib")) {
                            vm.setHookingRuntimePath("")
                        }
                    }
                    Button("Choose…") {
                        pickRuntimeDylib()
                    }
                }
            }

            QLSettingsDivider()

            QLSettingsRow(String(localized: "Injected tweaks"), subtitle: tweaksSubtitle) {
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
            QLIconButton(icon: .trash, isDestructive: true, help: String(localized: "Remove tweak")) {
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
