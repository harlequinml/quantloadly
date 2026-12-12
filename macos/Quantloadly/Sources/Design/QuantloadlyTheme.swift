import AppKit
import SwiftUI

public enum QLSpacing {
    public static let xs: CGFloat = 4
    public static let sm: CGFloat = 8
    public static let md: CGFloat = 12
    public static let lg: CGFloat = 16
    public static let xl: CGFloat = 20
    public static let xxl: CGFloat = 24
}

public enum QLControlWidth {
    public static let standard: CGFloat = 220
    public static let compact: CGFloat = 160
}

public enum QLRadius {
    public static let tag: CGFloat = 6
    public static let control: CGFloat = 8
    public static let card: CGFloat = 14
    public static let panel: CGFloat = 16
}

public enum QLType {
    public static let mono = Font.system(size: 11, weight: .regular, design: .monospaced)
    public static let meta = Font.system(size: 11, weight: .regular)
    public static let keycap = Font.system(size: 11, weight: .medium, design: .rounded)
    public static let caption = Font.system(size: 12, weight: .regular)
    public static let captionMedium = Font.system(size: 12, weight: .medium)
    public static let captionMono = Font.system(size: 12, weight: .regular, design: .monospaced)
    public static let body = Font.system(size: 13, weight: .regular)
    public static let bodyMedium = Font.system(size: 13, weight: .medium)
    public static let sectionTitle = Font.system(size: 14, weight: .medium)
    public static let sheetTitle = Font.system(size: 15, weight: .semibold)
    public static let codeInput = Font.system(size: 15, weight: .medium, design: .monospaced)
}

public enum QLTone: Sendable {
    case neutral
    case positive
    case warning
    case danger
}

public enum QLMotion {
    public static let quick = Animation.timingCurve(0.22, 1, 0.36, 1, duration: 0.18)
    public static let standard = Animation.timingCurve(0.22, 1, 0.36, 1, duration: 0.26)
}

public enum QLPalette {
    public static func cardSurface(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.045) : Color(nsColor: .controlBackgroundColor)
    }

    public static func raisedSurface(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.075) : Color.black.opacity(0.04)
    }

    public static func hoverSurface(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.06) : Color.black.opacity(0.045)
    }

    public static func activeSurface(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.11) : Color.black.opacity(0.08)
    }

    public static func hairline(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.085) : Color.black.opacity(0.075)
    }

    public static func strongHairline(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.18) : Color.black.opacity(0.16)
    }

    public static func primaryButtonFill(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(white: 0.93) : Color(white: 0.11)
    }

    public static func primaryButtonForeground(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(white: 0.08) : Color.white
    }

    public static func accent(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 0.42, green: 0.70, blue: 1.00) : Color(red: 0.11, green: 0.41, blue: 0.78)
    }

    public static func trackSurface(for scheme: ColorScheme) -> Color {
        Color.primary.opacity(scheme == .dark ? 0.14 : 0.12)
    }

    public static func toneColor(_ tone: QLTone, for scheme: ColorScheme) -> Color {
        switch tone {
        case .neutral: return .secondary
        case .positive: return scheme == .dark ? Color(red: 0.30, green: 0.76, blue: 0.54) : Color(red: 0.07, green: 0.47, blue: 0.22)
        case .warning: return scheme == .dark ? Color(red: 0.92, green: 0.66, blue: 0.24) : Color(red: 0.60, green: 0.33, blue: 0.02)
        case .danger: return scheme == .dark ? Color(red: 1.00, green: 0.52, blue: 0.52) : Color(red: 0.77, green: 0.12, blue: 0.14)
        }
    }

    public static func badgeBackground(_ tone: QLTone, for scheme: ColorScheme) -> Color {
        if tone == .neutral {
            return raisedSurface(for: scheme)
        }
        return toneColor(tone, for: scheme).opacity(scheme == .dark ? 0.14 : 0.10)
    }

    public static func badgeHairline(_ tone: QLTone, for scheme: ColorScheme) -> Color {
        if tone == .neutral {
            return hairline(for: scheme)
        }
        return toneColor(tone, for: scheme).opacity(scheme == .dark ? 0.30 : 0.24)
    }
}

public struct QLCardModifier: ViewModifier {
    @Environment(\.colorScheme) private var colorScheme
    let padding: CGFloat
    let radius: CGFloat

    public func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            .padding(padding)
            .background(QLPalette.cardSurface(for: colorScheme), in: shape)
            .clipShape(shape)
            .overlay(shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 0.75))
            .shadow(color: colorScheme == .light ? Color.black.opacity(0.035) : .clear,
                    radius: colorScheme == .light ? 1.5 : 0, x: 0, y: colorScheme == .light ? 0.5 : 0)
    }
}

public extension View {
    func qlCard(padding: CGFloat = QLSpacing.lg, radius: CGFloat = QLRadius.card) -> some View {
        modifier(QLCardModifier(padding: padding, radius: radius))
    }
}

public struct QLHairline: View {
    @Environment(\.colorScheme) private var colorScheme

    public init() {}

    public var body: some View {
        Rectangle()
            .fill(QLPalette.hairline(for: colorScheme))
            .frame(height: 0.75)
    }
}

public struct QLStatusDot: View {
    @Environment(\.colorScheme) private var colorScheme
    let tone: QLTone
    let size: CGFloat

    public init(active: Bool, size: CGFloat = 6) {
        self.tone = active ? .positive : .neutral
        self.size = size
    }

    public init(tone: QLTone, size: CGFloat = 6) {
        self.tone = tone
        self.size = size
    }

    public var body: some View {
        let fill = tone == .neutral
            ? Color.secondary.opacity(0.45)
            : QLPalette.toneColor(tone, for: colorScheme)
        Circle()
            .fill(fill)
            .frame(width: size, height: size)
    }
}

public struct QLSpecBadge: View {
    @Environment(\.colorScheme) private var colorScheme
    let text: String
    let tone: QLTone

    public init(_ text: String, tone: QLTone = .neutral) {
        self.text = text
        self.tone = tone
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
        let fg: Color = tone == .neutral ? .secondary : QLPalette.toneColor(tone, for: colorScheme)
        Text(text)
            .font(QLType.mono)
            .monospacedDigit()
            .lineLimit(1)
            .foregroundStyle(fg)
            .padding(.horizontal, QLSpacing.sm)
            .padding(.vertical, 2)
            .background(QLPalette.badgeBackground(tone, for: colorScheme), in: shape)
            .overlay(shape.strokeBorder(QLPalette.badgeHairline(tone, for: colorScheme), lineWidth: 0.75))
    }
}

public enum QLFormat {
    public static func appIDs(_ count: Int) -> String {
        count == 1 ? "1 App ID" : "\(count) App IDs"
    }

    public static func appIDsRemaining(_ count: Int) -> String {
        count == 1 ? "1 App ID remaining" : "\(count) App IDs remaining"
    }

    public static func connectionLabel(_ raw: String) -> String {
        switch raw.lowercased() {
        case "usb": return "USB"
        case "wifi": return "Wi-Fi"
        case "local_mac": return "Local Mac"
        default: return raw.uppercased()
        }
    }

    public static func parseISO8601(_ raw: String) -> Date? {
        let withFrac = ISO8601DateFormatter()
        withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = withFrac.date(from: raw) {
            return date
        }
        let standard = ISO8601DateFormatter()
        standard.formatOptions = [.withInternetDateTime]
        return standard.date(from: raw)
    }

    public static func expiryInfo(for isoString: String) -> (text: String, tone: QLTone) {
        guard let expiryDate = parseISO8601(isoString) else {
            return ("Expires \(isoString.prefix(10))", .neutral)
        }
        let remaining = expiryDate.timeIntervalSinceNow
        if remaining <= 0 {
            return ("Expired", .danger)
        }
        if remaining < 86_400 {
            let hours = max(1, Int(ceil(remaining / 3600)))
            return (hours == 1 ? "Expires in 1 hour" : "Expires in \(hours) hours", .warning)
        }
        let days = Int(ceil(remaining / 86_400))
        if days == 1 || days == 2 {
            return (days == 1 ? "Expires in 1 day" : "Expires in 2 days", .warning)
        }
        return ("Expires in \(days) days", .neutral)
    }

    public static func expiryFraction(for isoString: String, from start: String? = nil) -> Double {
        guard let expiryDate = parseISO8601(isoString) else { return 0 }
        let remaining = expiryDate.timeIntervalSinceNow
        guard remaining > 0 else { return 0 }
        guard let start = start.flatMap(parseISO8601) else { return 1 }
        return min(1, remaining / max(1, expiryDate.timeIntervalSince(start)))
    }

    public static func formattedLocalRefresh(_ isoString: String) -> String? {
        guard let date = parseISO8601(isoString) else { return nil }
        if Calendar.current.isDateInToday(date) {
            return date.formatted(date: .omitted, time: .shortened)
        }
        return date.formatted(.dateTime.month(.abbreviated).day().hour().minute())
    }
}

public struct QLSettingsContainer<Content: View>: View {
    let content: Content

    public init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: QLSpacing.xxl) {
            content
        }
        .frame(maxWidth: 700, alignment: .leading)
        .padding(.horizontal, QLSpacing.xl)
        .padding(.vertical, QLSpacing.lg)
        .frame(maxWidth: .infinity, alignment: .top)
    }
}

public struct QLSettingsDivider: View {
    public init() {}

    public var body: some View {
        QLHairline().padding(.horizontal, QLSpacing.lg)
    }
}

public struct QLSettingsRow<Trailing: View>: View {
    let title: String
    let subtitle: String?
    let trailing: Trailing

    public init(_ title: String, subtitle: String? = nil, @ViewBuilder trailing: () -> Trailing) {
        self.title = title
        self.subtitle = subtitle
        self.trailing = trailing()
    }

    public var body: some View {
        HStack(alignment: .center, spacing: QLSpacing.md) {
            VStack(alignment: .leading, spacing: 2) {
                Text(NSLocalizedString(title, comment: ""))
                    .font(QLType.body)
                if let subtitle, !subtitle.isEmpty {
                    Text(NSLocalizedString(subtitle, comment: ""))
                        .font(QLType.caption)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: QLSpacing.md)
            trailing
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, QLSpacing.md)
        .frame(minHeight: 44)
    }
}

public struct QLSettingsSection<HeaderTrailing: View, Content: View>: View {
    let title: String
    let footer: String?
    let headerTrailing: HeaderTrailing
    let content: Content

    public init(
        _ title: String,
        footer: String? = nil,
        @ViewBuilder headerTrailing: () -> HeaderTrailing,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title; self.footer = footer
        self.headerTrailing = headerTrailing(); self.content = content()
    }

    public init(_ title: String, footer: String? = nil, @ViewBuilder content: () -> Content) where HeaderTrailing == EmptyView {
        self.init(title, footer: footer, headerTrailing: { EmptyView() }, content: content)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: QLSpacing.sm) {
            HStack(alignment: .center, spacing: QLSpacing.sm) {
                Text(NSLocalizedString(title, comment: ""))
                    .font(QLType.sectionTitle)
                    .padding(.leading, QLSpacing.xs)
                Spacer()
                headerTrailing
            }
            VStack(alignment: .leading, spacing: 0) {
                content
            }
            .qlCard(padding: 0, radius: QLRadius.card)
            if let footer, !footer.isEmpty {
                Text(NSLocalizedString(footer, comment: ""))
                    .font(QLType.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, QLSpacing.xs)
            }
        }
    }
}

public struct QLSidebarIcon: View {
    let icon: QLIcon
    let isSelected: Bool

    public init(icon: QLIcon, isSelected: Bool = false) {
        self.icon = icon
        self.isSelected = isSelected
    }

    public var body: some View {
        QLIconView(icon, size: QLIconSize.regular)
            .foregroundStyle(isSelected ? .primary : .secondary)
            .frame(width: 20, height: 20)
    }
}
