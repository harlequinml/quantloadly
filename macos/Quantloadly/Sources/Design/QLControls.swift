import SwiftUI

public struct QLPrimaryButtonStyle: ButtonStyle {
    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        QLActionButtonBody(variant: .primary, configuration: configuration)
    }
}

public extension ButtonStyle where Self == QLPrimaryButtonStyle {
    static var qlPrimary: QLPrimaryButtonStyle { QLPrimaryButtonStyle() }
}

public struct QLSecondaryButtonStyle: ButtonStyle {
    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        QLActionButtonBody(variant: .secondary, configuration: configuration)
    }
}

public extension ButtonStyle where Self == QLSecondaryButtonStyle {
    static var qlSecondary: QLSecondaryButtonStyle { QLSecondaryButtonStyle() }
}

private struct QLActionButtonBody: View {
    enum Variant {
        case primary
        case secondary
    }

    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isHovered = false
    let variant: Variant
    let configuration: ButtonStyle.Configuration

    private var foreground: Color {
        switch variant {
        case .primary:
            return isEnabled ? QLPalette.primaryButtonForeground(for: colorScheme) : Color.secondary.opacity(0.75)
        case .secondary:
            return isEnabled ? Color.primary : Color.secondary.opacity(0.6)
        }
    }

    private var background: Color {
        guard isEnabled else { return QLPalette.raisedSurface(for: colorScheme) }
        switch variant {
        case .primary:
            return QLPalette.primaryButtonFill(for: colorScheme)
                .opacity(configuration.isPressed ? 0.80 : (isHovered ? 0.90 : 1.0))
        case .secondary:
            if configuration.isPressed { return QLPalette.activeSurface(for: colorScheme) }
            if isHovered { return QLPalette.hoverSurface(for: colorScheme) }
            return QLPalette.raisedSurface(for: colorScheme)
        }
    }

    private var borderColor: Color {
        switch variant {
        case .primary: return isEnabled ? Color.clear : QLPalette.hairline(for: colorScheme)
        case .secondary: return QLPalette.hairline(for: colorScheme)
        }
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.control, style: .continuous)

        configuration.label
            .font(QLType.bodyMedium)
            .foregroundStyle(foreground)
            .padding(.horizontal, QLSpacing.md)
            .frame(minHeight: 28)
            .background(background, in: shape)
            .overlay(shape.strokeBorder(borderColor, lineWidth: 0.75))
            .scaleEffect(isEnabled && configuration.isPressed && !reduceMotion ? 0.98 : 1.0)
            .contentShape(shape)
            .onHover { isHovered = $0 }
            .animation(reduceMotion ? nil : QLMotion.quick, value: isHovered)
            .animation(reduceMotion ? nil : QLMotion.quick, value: configuration.isPressed)
    }
}

public struct QLIconButton: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isHovered = false
    let icon: QLIcon
    let size: CGFloat
    let dimension: CGFloat
    let isDestructive: Bool
    let help: String
    let action: () -> Void

    public init(
        icon: QLIcon,
        size: CGFloat = QLIconSize.micro,
        dimension: CGFloat = 28,
        isDestructive: Bool = false,
        help: String,
        action: @escaping () -> Void
    ) {
        self.icon = icon
        self.size = size
        self.dimension = dimension
        self.isDestructive = isDestructive
        self.help = help
        self.action = action
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        let activeHover = isEnabled && isHovered
        let iconColor: Color = {
            if activeHover && isDestructive {
                return QLPalette.toneColor(.danger, for: colorScheme)
            }
            return activeHover ? .primary : .secondary
        }()

        Button(action: action) {
            QLIconView(icon, size: size)
                .foregroundStyle(iconColor)
                .frame(width: dimension, height: dimension)
        }
        .buttonStyle(
            QLIconButtonStyle(
                shape: shape,
                isEnabled: isEnabled,
                isHovered: activeHover,
                reduceMotion: reduceMotion,
                colorScheme: colorScheme
            )
        )
        .opacity(isEnabled ? 1.0 : 0.4)
        .accessibilityLabel(help)
        .help(help)
        .onHover { isHovered = $0 }
        .animation(reduceMotion ? nil : QLMotion.quick, value: activeHover)
    }
}

private struct QLIconButtonStyle: ButtonStyle {
    let shape: RoundedRectangle
    let isEnabled: Bool
    let isHovered: Bool
    let reduceMotion: Bool
    let colorScheme: ColorScheme

    func makeBody(configuration: Configuration) -> some View {
        let isPressed = isEnabled && configuration.isPressed
        let bg: Color = {
            guard isEnabled else { return .clear }
            if isPressed { return QLPalette.activeSurface(for: colorScheme) }
            if isHovered { return QLPalette.hoverSurface(for: colorScheme) }
            return .clear
        }()

        configuration.label
            .background(bg, in: shape)
            .contentShape(shape)
            .scaleEffect(isPressed && !reduceMotion ? 0.96 : 1.0)
            .animation(reduceMotion ? nil : QLMotion.quick, value: configuration.isPressed)
    }
}

public struct QLKeycap: View {
    @Environment(\.colorScheme) private var colorScheme
    let label: String

    public init(_ label: String) {
        self.label = label
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        Text(label)
            .font(QLType.keycap)
            .foregroundStyle(.secondary)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(QLPalette.raisedSurface(for: colorScheme), in: shape)
            .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
    }
}

public struct QLDisclosureRow<Content: View>: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isHovered = false
    let title: String
    @Binding var isExpanded: Bool
    let font: Font
    let content: Content

    public init(
        _ title: String,
        isExpanded: Binding<Bool>,
        font: Font = QLType.body,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title
        self._isExpanded = isExpanded
        self.font = font
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : QLMotion.standard) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: QLSpacing.sm) {
                    Text(NSLocalizedString(title, comment: ""))
                        .font(font)
                        .foregroundStyle(.primary)
                    Spacer()
                    QLIconView(.chevronRight, size: QLIconSize.micro)
                        .foregroundStyle(.secondary)
                        .rotationEffect(.degrees(isExpanded ? 90 : 0))
                }
                .padding(.horizontal, QLSpacing.lg)
                .padding(.vertical, QLSpacing.md)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(
                QLDisclosureButtonStyle(
                    isHovered: isHovered,
                    reduceMotion: reduceMotion,
                    colorScheme: colorScheme
                )
            )
            .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")
            .onHover { isHovered = $0 }
            .animation(reduceMotion ? nil : QLMotion.quick, value: isHovered)

            if isExpanded {
                QLSettingsDivider()
                content
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .move(edge: .top)))
            }
        }
        .clipped()
    }
}

private struct QLDisclosureButtonStyle: ButtonStyle {
    let isHovered: Bool
    let reduceMotion: Bool
    let colorScheme: ColorScheme

    func makeBody(configuration: Configuration) -> some View {
        let bg: Color = {
            if configuration.isPressed { return QLPalette.activeSurface(for: colorScheme) }
            if isHovered { return QLPalette.hoverSurface(for: colorScheme) }
            return .clear
        }()

        configuration.label
            .background(bg)
            .animation(reduceMotion ? nil : QLMotion.quick, value: configuration.isPressed)
    }
}

public struct QLToolbarToggleLabel: View {
    @Environment(\.colorScheme) private var colorScheme
    let icon: QLIcon
    let isActive: Bool

    public init(icon: QLIcon, isActive: Bool) {
        self.icon = icon
        self.isActive = isActive
    }

    public var body: some View {
        QLIconView(icon, size: QLIconSize.regular)
            .foregroundStyle(isActive ? QLPalette.accent(for: colorScheme) : Color.secondary)
    }
}

public struct QLLifespanBar: View {
    @Environment(\.colorScheme) private var colorScheme
    let fraction: Double
    let tone: QLTone
    let width: CGFloat

    public init(fraction: Double, tone: QLTone, width: CGFloat = 84) {
        self.fraction = fraction
        self.tone = tone
        self.width = width
    }

    public var body: some View {
        let clamped = min(1.0, max(0.0, fraction))
        let segWidth = max(1, (width - 12) / 7)
        let fillColor: Color = tone == .neutral
            ? QLPalette.accent(for: colorScheme)
            : QLPalette.toneColor(tone, for: colorScheme)

        HStack(spacing: 2) {
            ForEach(0..<7, id: \.self) { idx in
                let segFill = min(1.0, max(0.0, clamped * 7.0 - Double(idx)))
                RoundedRectangle(cornerRadius: 2, style: .continuous)
                    .fill(QLPalette.trackSurface(for: colorScheme))
                    .frame(width: segWidth, height: 4)
                    .overlay(alignment: .leading) {
                        if segFill > 0 {
                            RoundedRectangle(cornerRadius: 2, style: .continuous)
                                .fill(fillColor)
                                .frame(width: min(segWidth, max(2, segWidth * segFill)), height: 4)
                        }
                    }
                    .frame(width: segWidth, height: 4, alignment: .leading)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Certificate validity")
        .accessibilityValue("\(Int((clamped * 100).rounded())) percent remaining")
    }
}

struct QLPlaceholder: View {
    @Environment(\.colorScheme) private var scheme
    let symbol: String
    let title: String
    let detail: String

    var body: some View {
        VStack(spacing: QLSpacing.sm) {
            Image(systemName: symbol)
                .font(.system(size: 32, weight: .regular))
                .foregroundStyle(QLPalette.accent(for: scheme))
                .padding(.bottom, QLSpacing.xs)
                .accessibilityHidden(true)
            Text(title).font(QLType.sheetTitle).foregroundStyle(QLPalette.heading(scheme))
            Text(detail).foregroundStyle(QLPalette.detail(scheme))
                .frame(maxWidth: 350)
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .padding(QLSpacing.lg)
        .frame(maxWidth: .infinity)
    }
}
