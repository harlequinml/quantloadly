import SwiftUI

extension DevicesAndAppsView {
    func appIconView(for app: ManagedAppDTO) -> some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        let bundleId = app.originalBundleId ?? app.signedBundleId
        return Group {
            if let icon = vm.cachedIcons[bundleId] {
                Image(nsImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFill()
                    .accessibilityHidden(true) // The app name next to it is read instead.
                    .frame(width: 36, height: 36)
                    .clipShape(shape)
                    .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
            } else {
                ZStack {
                    shape
                        .fill(QLPalette.raisedSurface(for: colorScheme))
                        .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
                    QLIconView(.package, size: QLIconSize.regular)
                        .foregroundStyle(.secondary)
                }
                .frame(width: 36, height: 36)
            }
        }
        .task(id: [bundleId, app.lastRefreshedAt ?? ""]) { await vm.loadIcon(bundleId: bundleId) }
    }

    struct HoverRow<Content: View>: View {
        @Environment(\.colorScheme) private var colorScheme
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        @State private var isHovered = false
        let content: Content

        init(@ViewBuilder content: () -> Content) {
            self.content = content()
        }

        var body: some View {
            content
                .background(isHovered ? QLPalette.hoverSurface(for: colorScheme) : Color.clear)
                .contentShape(Rectangle())
                .onHover { isHovered = $0 }
                .animation(reduceMotion ? nil : QLMotion.quick, value: isHovered)
        }
    }
}
