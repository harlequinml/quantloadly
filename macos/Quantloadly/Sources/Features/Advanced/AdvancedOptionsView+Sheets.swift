import SwiftUI

extension AdvancedOptionsView {
    var pluginsSheet: some View {
        let plugins = vm.preflight?.plugins ?? []
        let allExcluded = !plugins.isEmpty && plugins.allSatisfy { vm.removedPluginPaths.contains($0.relativePath) }
        return VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("App extensions")
                        .font(QLType.sheetTitle)
                    Text("Excluding extensions saves \(QLFormat.appIDs(vm.removedPluginPaths.count))")
                        .font(QLType.caption)
                        .monospacedDigit()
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

            QLHairline()
            pluginsListScroll(plugins)
            QLHairline()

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
                                    .font(QLType.meta)
                                    .foregroundStyle(.secondary)
                            }
                            Toggle("Include \(plugin.name)", isOn: Binding(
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
                        .font(QLType.sheetTitle)
                    Text("Add or replace keys before signing")
                        .font(QLType.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button {
                    vm.infoPlistEntries.append(InfoPlistEntry(key: "", valueType: "String", value: ""))
                } label: {
                    HStack(spacing: QLSpacing.xs) {
                        QLIconView(.plus, size: QLIconSize.micro)
                        Text("Add field")
                    }
                }
            }
            .padding(.horizontal, QLSpacing.xl)
            .padding(.vertical, QLSpacing.lg)

            QLHairline()
            plistEntriesScroll
            QLHairline()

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
                    .font(QLType.caption)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 48)
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    plistHeaderRow
                    QLSettingsDivider()
                    ForEach($vm.infoPlistEntries) { $entry in
                        if entry.id != vm.infoPlistEntries.first?.id { QLSettingsDivider() }
                        plistEntryRow($entry)
                    }
                }
                .qlCard(padding: 0, radius: QLRadius.card)
                .padding(QLSpacing.xl)
            }
        }
    }

    private var plistHeaderRow: some View {
        HStack(spacing: QLSpacing.sm) {
            Text("Key")
                .frame(width: 180, alignment: .leading)
            Text("Type")
                .frame(width: 88, alignment: .leading)
            Text("Value")
                .frame(maxWidth: .infinity, alignment: .leading)
            Spacer()
                .frame(width: 24)
        }
        .font(QLType.meta)
        .foregroundStyle(.secondary)
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.sm)
    }

    private func plistEntryRow(_ entry: Binding<InfoPlistEntry>) -> some View {
        HStack(spacing: QLSpacing.sm) {
            TextField("Key", text: entry.key)
                .textFieldStyle(.roundedBorder)
                .font(QLType.captionMono)
                .frame(width: 180)
            Picker("Value type", selection: entry.valueType) {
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
            plistValueField(entry)
            QLIconButton(icon: .trash, isDestructive: true, help: String(localized: "Remove field")) {
                let targetId = entry.wrappedValue.id
                vm.infoPlistEntries.removeAll { $0.id == targetId }
            }
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.sm)
    }

    @ViewBuilder
    private func plistValueField(_ entry: Binding<InfoPlistEntry>) -> some View {
        if entry.valueType.wrappedValue == "Bool" {
            Picker("Boolean value", selection: Binding(
                get: { entry.value.wrappedValue.lowercased() == "true" ? "true" : "false" },
                set: { entry.value.wrappedValue = $0 }
            )) {
                Text("true").tag("true")
                Text("false").tag("false")
            }
            .labelsHidden()
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            let isInvalid = entry.valueType.wrappedValue == "Int" && Int(entry.value.wrappedValue) == nil
            TextField("Value", text: entry.value)
                .foregroundStyle(isInvalid ? QLPalette.toneColor(.danger, for: colorScheme) : Color.primary)
                .textFieldStyle(.roundedBorder)
                .font(QLType.captionMono)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
