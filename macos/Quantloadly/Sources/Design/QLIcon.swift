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
    case alert = "ql-icon-alert"
    case copy = "ql-icon-copy"
    case search = "ql-icon-search"
    case shield = "ql-icon-shield"
    case success = "ql-icon-success"
}

public enum QLIconSize {
    public static let micro: CGFloat = 14
    public static let regular: CGFloat = 16
    public static let emptyState: CGFloat = 20
}

public struct QLIconView: View {
    let icon: QLIcon
    let size: CGFloat

    public init(_ icon: QLIcon, size: CGFloat = QLIconSize.regular) {
        self.icon = icon
        self.size = size
    }

    public var body: some View {
        Image(systemName: icon.symbol)
            .font(.system(size: size, weight: .medium))
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

extension QLIcon {
    var symbol: String {
        switch self {
        case .sideload: "square.and.arrow.down"
        case .devices: "iphone.gen3"
        case .settings: "gearshape"
        case .console: "terminal"
        case .refresh: "arrow.clockwise"
        case .eye: "eye"
        case .eyeOff: "eye.slash"
        case .package: "shippingbox"
        case .uploadDrop: "tray.and.arrow.down"
        case .plus: "plus"
        case .minus: "minus"
        case .chevronRight: "chevron.right"
        case .close: "xmark"
        case .trash: "trash"
        case .file: "doc"
        case .alert: "exclamationmark.triangle"
        case .copy: "doc.on.doc"
        case .search: "magnifyingglass"
        case .shield: "checkmark.shield"
        case .success: "checkmark.circle"
        }
    }
}

public struct QLEmptyIconWell: View {
    @Environment(\.colorScheme) private var colorScheme
    let icon: QLIcon
    let dimension: CGFloat
    let isHighlighted: Bool
    let dashed: Bool

    public init(
        _ icon: QLIcon,
        dimension: CGFloat = 44,
        isHighlighted: Bool = false,
        dashed: Bool = false
    ) {
        self.icon = icon
        self.dimension = dimension
        self.isHighlighted = isHighlighted
        self.dashed = dashed
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)
        let accent = QLPalette.accent(for: colorScheme)
        let fill = isHighlighted
            ? accent.opacity(colorScheme == .dark ? 0.16 : 0.10)
            : QLPalette.raisedSurface(for: colorScheme)
        let strokeColor = isHighlighted
            ? accent.opacity(0.75)
            : (dashed ? QLPalette.strongHairline(for: colorScheme) : QLPalette.hairline(for: colorScheme))
        let iconColor: Color = isHighlighted ? accent : .secondary

        ZStack {
            shape.fill(fill)
            if dashed {
                shape.strokeBorder(strokeColor, style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
            } else {
                shape.strokeBorder(strokeColor, lineWidth: 0.75)
            }
            QLIconView(icon, size: QLIconSize.emptyState)
                .foregroundStyle(iconColor)
        }
        .frame(width: dimension, height: dimension)
    }
}

public struct QLFlowLayout: Layout {
    private struct LineItem {
        let x: CGFloat
        let size: CGSize
    }

    private struct Line {
        let y: CGFloat
        let height: CGFloat
        let items: [LineItem]
    }

    private struct Placement {
        let origin: CGPoint
        let size: CGSize
    }

    private struct Arrangement {
        let size: CGSize
        let placements: [Placement]
    }

    public var spacing: CGFloat
    public var lineSpacing: CGFloat
    public var verticalAlignment: VerticalAlignment

    public init(
        spacing: CGFloat = QLSpacing.sm,
        lineSpacing: CGFloat = QLSpacing.xs,
        verticalAlignment: VerticalAlignment = .center
    ) {
        self.spacing = spacing
        self.lineSpacing = lineSpacing
        self.verticalAlignment = verticalAlignment
    }

    public func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        let maxWidth = proposal.width ?? .greatestFiniteMagnitude
        return arrange(maxWidth: maxWidth, subviews: subviews).size
    }

    public func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let arrangement = arrange(maxWidth: bounds.width, subviews: subviews)
        for (index, placement) in arrangement.placements.enumerated() {
            subviews[index].place(
                at: CGPoint(x: bounds.minX + placement.origin.x, y: bounds.minY + placement.origin.y),
                proposal: ProposedViewSize(placement.size)
            )
        }
    }

    private func arrange(maxWidth: CGFloat, subviews: Subviews) -> Arrangement {
        let itemProposal = ProposedViewSize(width: maxWidth.isFinite && maxWidth > 0 ? maxWidth : nil, height: nil)
        var lines: [Line] = []
        var currentItems: [LineItem] = []
        var cursorX: CGFloat = 0
        var cursorY: CGFloat = 0
        var lineHeight: CGFloat = 0
        var totalWidth: CGFloat = 0

        for subview in subviews {
            let itemSize = subview.sizeThatFits(itemProposal)
            if !currentItems.isEmpty && cursorX + itemSize.width > maxWidth {
                lines.append(Line(y: cursorY, height: lineHeight, items: currentItems))
                cursorX = 0
                cursorY += lineHeight + lineSpacing
                lineHeight = 0
                currentItems = []
            }
            currentItems.append(LineItem(x: cursorX, size: itemSize))
            totalWidth = max(totalWidth, cursorX + itemSize.width)
            cursorX += itemSize.width + spacing
            lineHeight = max(lineHeight, itemSize.height)
        }
        if !currentItems.isEmpty {
            lines.append(Line(y: cursorY, height: lineHeight, items: currentItems))
        }

        let placements = lines.flatMap { line in
            line.items.map { item in
                let y = line.y + verticalOffset(itemHeight: item.size.height, lineHeight: line.height)
                return Placement(origin: CGPoint(x: item.x, y: y), size: item.size)
            }
        }
        let totalHeight = lines.last.map { $0.y + $0.height } ?? 0
        let resolvedWidth = maxWidth.isFinite ? min(maxWidth, max(totalWidth, 0)) : totalWidth
        return Arrangement(size: CGSize(width: resolvedWidth, height: totalHeight), placements: placements)
    }

    private func verticalOffset(itemHeight: CGFloat, lineHeight: CGFloat) -> CGFloat {
        switch verticalAlignment {
        case .top: return 0
        case .bottom: return lineHeight - itemHeight
        default: return (lineHeight - itemHeight) / 2
        }
    }
}
