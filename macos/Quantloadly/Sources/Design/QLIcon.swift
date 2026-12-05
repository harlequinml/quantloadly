import SwiftUI

public enum QLIcon: String, CaseIterable, Sendable {
    case sideload = "ql-icon-sideload"
    case devices = "ql-icon-devices"
    case settings = "ql-icon-settings"
    case console = "ql-icon-console"
    case refresh = "ql-icon-refresh"
    case eye = "ql-icon-eye"
    case eyeOff = "ql-icon-eye-off"
    case package = "ql-icon-package"
    case uploadDrop = "ql-icon-upload-drop"
    case plus = "ql-icon-plus"
    case minus = "ql-icon-minus"
    case chevronRight = "ql-icon-chevron-right"
    case close = "ql-icon-close"
    case trash = "ql-icon-trash"
    case file = "ql-icon-file"
    case folder = "ql-icon-folder"
    case alert = "ql-icon-alert"
    case copy = "ql-icon-copy"
    case search = "ql-icon-search"
    case message = "ql-icon-message"
    case shield = "ql-icon-shield"
    case check = "ql-icon-check"
}

public struct QLIconView: View {
    let icon: QLIcon
    let size: CGFloat

    public init(_ icon: QLIcon, size: CGFloat = 14) {
        self.icon = icon
        self.size = size
    }

    public var body: some View {
        Image(icon.rawValue)
            .renderingMode(.template)
            .resizable()
            .interpolation(.high)
            .scaledToFit()
            .frame(width: size, height: size)
    }
}

public struct QLFlowLayout: Layout {
    public var spacing: CGFloat
    public var lineSpacing: CGFloat

    public init(spacing: CGFloat = 6, lineSpacing: CGFloat = 6) {
        self.spacing = spacing
        self.lineSpacing = lineSpacing
    }

    public func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        let maxWidth = proposal.width ?? .greatestFiniteMagnitude
        let arrangement = arrange(maxWidth: maxWidth, subviews: subviews)
        return arrangement.size
    }

    public func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let arrangement = arrange(maxWidth: bounds.width, subviews: subviews)
        for (index, origin) in arrangement.origins.enumerated() {
            subviews[index].place(
                at: CGPoint(x: bounds.minX + origin.x, y: bounds.minY + origin.y),
                proposal: ProposedViewSize(subviews[index].sizeThatFits(.unspecified))
            )
        }
    }

    private func arrange(
        maxWidth: CGFloat,
        subviews: Subviews
    ) -> (size: CGSize, origins: [CGPoint]) {
        var origins: [CGPoint] = []
        var cursorX: CGFloat = 0
        var cursorY: CGFloat = 0
        var lineHeight: CGFloat = 0
        var totalWidth: CGFloat = 0

        for subview in subviews {
            let itemSize = subview.sizeThatFits(.unspecified)
            if cursorX > 0 && cursorX + itemSize.width > maxWidth {
                cursorX = 0
                cursorY += lineHeight + lineSpacing
                lineHeight = 0
            }
            origins.append(CGPoint(x: cursorX, y: cursorY))
            cursorX += itemSize.width + spacing
            lineHeight = max(lineHeight, itemSize.height)
            totalWidth = max(totalWidth, cursorX - spacing)
        }

        let totalHeight = subviews.isEmpty ? 0 : cursorY + lineHeight
        let resolvedWidth = maxWidth.isFinite ? min(maxWidth, max(totalWidth, 0)) : totalWidth
        return (CGSize(width: resolvedWidth, height: totalHeight), origins)
    }
}

public struct QLTopProgressiveBlurModifier: ViewModifier {
    let height: CGFloat

    public func body(content: Content) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            content.scrollEdgeEffectStyle(.soft, for: .top)
        } else {
            fallbackOverlay(for: content)
        }
        #else
        fallbackOverlay(for: content)
        #endif
    }

    private func fallbackOverlay(for content: Content) -> some View {
        content.overlay(alignment: .top) {
            ZStack {
                Rectangle()
                    .fill(.regularMaterial)
                    .mask(
                        LinearGradient(
                            stops: [
                                .init(color: .black, location: 0.0),
                                .init(color: .black.opacity(0.85), location: 0.35),
                                .init(color: .black.opacity(0.35), location: 0.68),
                                .init(color: .clear, location: 1.0)
                            ],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )
                LinearGradient(
                    stops: [
                        .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.82), location: 0.0),
                        .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.35), location: 0.55),
                        .init(color: .clear, location: 1.0)
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
            }
            .frame(height: height)
            .ignoresSafeArea(edges: .top)
            .allowsHitTesting(false)
        }
    }
}

public extension View {
    func qlTopProgressiveBlur(height: CGFloat = 68) -> some View {
        modifier(QLTopProgressiveBlurModifier(height: height))
    }
}
