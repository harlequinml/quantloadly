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

public enum QLRadius {
    public static let tag: CGFloat = 6
    public static let control: CGFloat = 8
    public static let card: CGFloat = 12
    public static let panel: CGFloat = 16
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

    public static func hairline(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.white.opacity(0.09) : Color.black.opacity(0.08)
    }

    public static func toneColor(_ tone: QLTone, for scheme: ColorScheme) -> Color {
        switch tone {
        case .neutral:
            return .secondary
        case .positive:
            return scheme == .dark
                ? Color(red: 0.30, green: 0.76, blue: 0.54)
                : Color(red: 0.09, green: 0.64, blue: 0.29)
        case .warning:
            return scheme == .dark
                ? Color(red: 0.90, green: 0.63, blue: 0.22)
                : Color(red: 0.76, green: 0.44, blue: 0.04)
        case .danger:
            return scheme == .dark
                ? Color(red: 0.90, green: 0.28, blue: 0.30)
                : Color(red: 0.86, green: 0.15, blue: 0.15)
        }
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
            .overlay(
                shape.strokeBorder(QLPalette.hairline(for: colorScheme), lineWidth: 1)
            )
            .shadow(
                color: colorScheme == .light ? Color.black.opacity(0.05) : .clear,
                radius: colorScheme == .light ? 2 : 0,
                x: 0,
                y: colorScheme == .light ? 1 : 0
            )
    }
}

public extension View {
    func qlCard(padding: CGFloat = QLSpacing.lg, radius: CGFloat = QLRadius.card) -> some View {
        modifier(QLCardModifier(padding: padding, radius: radius))
    }
}

public struct QLStatusDot: View {
    @Environment(\.colorScheme) private var colorScheme
    let active: Bool
    let size: CGFloat

    public init(active: Bool, size: CGFloat = 8) {
        self.active = active
        self.size = size
    }

    public var body: some View {
        Circle()
            .fill(active ? QLPalette.toneColor(.positive, for: colorScheme) : Color.secondary.opacity(0.45))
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
        let fill: Color = tone == .neutral
            ? QLPalette.raisedSurface(for: colorScheme)
            : QLPalette.toneColor(tone, for: colorScheme).opacity(colorScheme == .dark ? 0.14 : 0.10)
        let border: Color = tone == .neutral
            ? QLPalette.hairline(for: colorScheme)
            : QLPalette.toneColor(tone, for: colorScheme).opacity(0.28)
        Text(text)
            .font(.system(size: 11, weight: .regular, design: .monospaced))
            .monospacedDigit()
            .foregroundStyle(fg)
            .padding(.horizontal, QLSpacing.sm)
            .padding(.vertical, QLSpacing.xs)
            .background(fill, in: shape)
            .overlay(shape.strokeBorder(border, lineWidth: 1))
    }
}

public enum QLFormat {
    public static func appIDs(_ count: Int) -> String {
        count == 1 ? "1 App ID" : "\(count) App IDs"
    }

    public static func appIDsRemaining(_ count: Int) -> String {
        count == 1 ? "1 App ID remaining" : "\(count) App IDs remaining"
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
            return ("Expires in \(hours)h", .warning)
        }
        let days = Int(ceil(remaining / 86_400))
        if days == 1 {
            return ("Expires in 1 day", .warning)
        }
        if days == 2 {
            return ("Expires in 2 days", .warning)
        }
        return ("Expires in \(days) days", .neutral)
    }

    public static func formattedLocalRefresh(_ isoString: String) -> String? {
        guard let date = parseISO8601(isoString) else { return nil }
        let formatter = DateFormatter()
        formatter.locale = .current
        formatter.timeZone = .current
        if Calendar.current.isDateInToday(date) {
            formatter.dateFormat = "HH:mm"
        } else {
            formatter.dateFormat = "MMM d, HH:mm"
        }
        return "Refreshed \(formatter.string(from: date))"
    }
}

public struct QLSettingsDivider: View {
    public init() {}

    public var body: some View {
        Divider().padding(.leading, QLSpacing.lg)
    }
}

public struct QLSettingsRow<Trailing: View>: View {
    let title: String
    let subtitle: String?
    let trailing: Trailing

    public init(
        _ title: String,
        subtitle: String? = nil,
        @ViewBuilder trailing: () -> Trailing
    ) {
        self.title = title
        self.subtitle = subtitle
        self.trailing = trailing()
    }

    public var body: some View {
        HStack(alignment: .center, spacing: QLSpacing.md) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.callout)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: QLSpacing.md)
            trailing
        }
        .padding(.horizontal, QLSpacing.lg)
        .padding(.vertical, 10)
    }
}

public struct QLSettingsSection<HeaderTrailing: View, Content: View>: View {
    let title: String
    let headerTrailing: HeaderTrailing
    let content: Content

    public init(
        _ title: String,
        @ViewBuilder headerTrailing: () -> HeaderTrailing,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title
        self.headerTrailing = headerTrailing()
        self.content = content()
    }

    public init(
        _ title: String,
        @ViewBuilder content: () -> Content
    ) where HeaderTrailing == EmptyView {
        self.title = title
        self.headerTrailing = EmptyView()
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: QLSpacing.sm) {
            HStack(alignment: .center, spacing: QLSpacing.sm) {
                Text(title)
                    .font(.system(size: 13, weight: .medium))
                Spacer()
                headerTrailing
            }
            VStack(alignment: .leading, spacing: 0) {
                content
            }
            .qlCard(padding: 0, radius: QLRadius.card)
        }
    }
}

public struct QLSidebarIcon: View {
    let systemName: String
    let tint: Color

    public init(systemName: String, tint: Color) {
        self.systemName = systemName
        self.tint = tint
    }

    public var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: QLRadius.tag, style: .continuous)
                .fill(tint)
            Image(systemName: systemName)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: 22, height: 22)
    }
}
