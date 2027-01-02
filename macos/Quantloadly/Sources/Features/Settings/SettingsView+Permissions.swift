import SwiftUI

extension SettingsView {
    @ViewBuilder
    var permissionsSection: some View {
        QLSettingsSection(
            "Permissions",
            footer: "macOS shows each request only once. After a refusal, allow it in System Settings."
        ) {
            if let permissions {
                notificationsRow(permissions)
                QLSettingsDivider()
                backgroundRow(permissions)
                if vm.settings.allowCustomLocalAnisette {
                    QLSettingsDivider()
                    localNetworkRow(permissions)
                }
            }
        }
    }

    private func notificationsRow(_ permissions: PermissionsModel) -> some View {
        QLSettingsRow(
            String(localized: "Notifications"),
            subtitle: String(localized: "Tell you how a background refresh ended")
        ) {
            switch permissions.notifications {
            case .allowed:
                permissionState(.positive, String(localized: "Allowed"))
            case .denied:
                permissionState(.danger, String(localized: "Not allowed"))
                Button("Open System Settings") { permissions.openNotificationSettings() }
            case .notDetermined:
                permissionState(.warning, String(localized: "Not requested"))
                Button("Request") { permissions.requestNotifications() }
            case nil:
                permissionState(.neutral, String(localized: "Helper is not running"))
                Button("Request") { permissions.requestNotifications() }
            }
        }
    }

    private func backgroundRow(_ permissions: PermissionsModel) -> some View {
        QLSettingsRow(
            String(localized: "Background activity"),
            subtitle: String(localized: "Refresh apps while the window is closed and after a restart")
        ) {
            switch BackgroundAccess([agentStatus, helperStatus]) {
            case .allowed:
                permissionState(.positive, String(localized: "Allowed"))
            case .needsApproval:
                permissionState(.danger, String(localized: "Not allowed"))
                Button("Open System Settings") { permissions.openLoginItems() }
            case .off:
                permissionState(.warning, String(localized: "Not requested"))
                Button("Request") { updateLaunchAgents(register: true) }
                    .disabled(isUpdatingAgent)
            }
        }
    }

    /// macOS has no way to read this permission. It asks on the first connection.
    private func localNetworkRow(_ permissions: PermissionsModel) -> some View {
        QLSettingsRow(
            String(localized: "Local network"),
            subtitle: String(localized: "Needed for an Anisette server in your network. macOS asks on the first connection.")
        ) {
            Button("Open System Settings") { permissions.openLocalNetworkSettings() }
        }
    }

    private func permissionState(_ tone: QLTone, _ label: String) -> some View {
        HStack(spacing: QLSpacing.xs) {
            QLStatusDot(tone: tone)
            Text(verbatim: label)
                .font(QLType.caption)
                .foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
    }
}
