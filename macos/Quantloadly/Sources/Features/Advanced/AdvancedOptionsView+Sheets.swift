import SwiftUI

extension AdvancedOptionsView {
    var pluginsSheet: some View {
        let plugins = vm.preflight?.plugins ?? []
        let allExcluded = !plugins.isEmpty && plugins.allSatisfy { vm.removedPluginPaths.contains($0.relativePath) }
        return VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("App extensions (PlugIns)")
                        .font(.system(size: 15, weight: .semibold))
                    Text("Excluding extensions saves \(QLFormat.appIDs(vm.removedPluginPaths.count))")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button(allExcluded ? "Enable all" : "Disable all") {
                    if allExcluded {
                        vm.removedPluginPaths.removeAll()
                    } else {
                        for plugin in plugins {
                            vm.removedPluginPaths.insert(plugin.relativePath)
                        }
                    }
                }
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.lg)

            Divider()
            pluginsListScroll(plugins)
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

    private func pluginsListScroll(_ plugins: [PluginInfoDTO]) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(plugins.enumerated()), id: \.element.id) { idx, plugin in
                    if idx > 0 { QLSettingsDivider() }
                    let isIncluded = !vm.removedPluginPaths.contains(plugin.relativePath)
                    QLSettingsRow(plugin.name, subtitle: plugin.bundleId) {
                        HStack(spacing: QLSpacing.sm) {
                            if !isIncluded {
                                Text("Excluded")
                                    .font(.system(size: 11))
                                    .foregroundStyle(.secondary)
                            }
                            Toggle("", isOn: Binding(
                                get: { !vm.removedPluginPaths.contains(plugin.relativePath) },
                                set: { keep in
                                    if keep {
                                        vm.removedPluginPaths.remove(plugin.relativePath)
                                    } else {
                                        vm.removedPluginPaths.insert(plugin.relativePath)
                                    }
                                }
                            ))
                            .toggleStyle(.switch)
                            .labelsHidden()
                        }
                    }
                }
            }
            .qlCard(padding: 0, radius: QLRadius.card)
            .padding(QLSpacing.xl)
        }
    }

    var plistEditorSheet: some View {
        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Info.plist overrides")
                        .font(.system(size: 15, weight: .semibold))
                    Text("Add or replace keys before signing")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button {
                    vm.infoPlistEntries.append(InfoPlistEntry(key: "", valueType: "String", value: ""))
                } label: {
                    HStack(spacing: 4) {
                        QLIconView(.plus, size: 12)
                        Text("Add field")
                    }
                }
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.lg)

            Divider()
            plistEntriesScroll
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

    private var plistEntriesScroll: some View {
        ScrollView {
            if vm.infoPlistEntries.isEmpty {
                Text("No custom Info.plist fields added")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 48)
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array($vm.infoPlistEntries.enumerated()), id: \.element.id) { idx, $entry in
                        if idx > 0 { QLSettingsDivider() }
                        plistEntryRow($entry)
                    }
                }
                .qlCard(padding: 0, radius: QLRadius.card)
                .padding(QLSpacing.xl)
            }
        }
    }

    private func plistEntryRow(_ entry: Binding<InfoPlistEntry>) -> some View {
        HStack(spacing: QLSpacing.sm) {
            TextField("Key", text: entry.key)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 12, design: .monospaced))
            Picker("", selection: entry.valueType) {
                Text("String").tag("String")
                Text("Bool").tag("Bool")
                Text("Int").tag("Int")
            }
            .labelsHidden()
            .frame(width: 88)
            .onChange(of: entry.valueType.wrappedValue) { _, newType in
                if newType == "Bool" && entry.value.wrappedValue != "true" && entry.value.wrappedValue != "false" {
                    entry.value.wrappedValue = "false"
                }
            }
            if entry.valueType.wrappedValue == "Bool" {
                Picker("", selection: Binding(
                    get: { entry.value.wrappedValue.lowercased() == "true" ? "true" : "false" },
                    set: { entry.value.wrappedValue = $0 }
                )) {
                    Text("true").tag("true")
                    Text("false").tag("false")
                }
                .labelsHidden()
                .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                TextField("Value", text: entry.value)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12, design: .monospaced))
            }
            Button(role: .destructive) {
                let targetId = entry.wrappedValue.id
                vm.infoPlistEntries.removeAll { $0.id == targetId }
            } label: {
                QLIconView(.trash, size: 12)
                    .foregroundStyle(.secondary)
                    .padding(4)
            }
            .buttonStyle(.borderless)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, QLSpacing.sm)
    }
}
