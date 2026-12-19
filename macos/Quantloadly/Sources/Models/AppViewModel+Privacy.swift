import Foundation

extension AppViewModel {
    public func redact(_ text: String) -> String {
        guard isPrivacyMode else { return text }
        if text.contains("@") {
            let parts = text.split(separator: "@", maxSplits: 1)
            let prefix = parts.first.map { String($0.prefix(2)) } ?? ""
            let domain = parts.count > 1 ? String(parts[1]) : ""
            return "\(prefix)***@\(domain)"
        }
        if text.count > 12 {
            return "\(text.prefix(4))…\(text.suffix(4))"
        }
        return "••••••"
    }

    public func redactDeviceName(
        _ name: String,
        productType: String? = nil,
        connection: String? = nil
    ) -> String {
        guard isPrivacyMode else { return name }
        if connection == "local_mac" { return String(localized: "This Mac") }
        let isIPad = productType?.localizedCaseInsensitiveContains("ipad") == true
            || name.localizedCaseInsensitiveContains("ipad")
        return isIPad ? "iPad" : "iPhone"
    }

    public func redactTeamName(_ name: String, isPaid: Bool) -> String {
        guard isPrivacyMode else { return name }
        return isPaid ? String(localized: "Apple Developer team") : String(localized: "Personal team")
    }

    public func redactPath(_ path: String) -> String {
        guard isPrivacyMode, !path.isEmpty else { return path }
        let ext = URL(fileURLWithPath: path).pathExtension
        return ext.isEmpty ? "••••••" : "••••.\(ext)"
    }

    public func redactDiagnostic(_ text: String) -> String {
        guard isPrivacyMode else { return text }
        return Self.redactSensitiveDiagnostic(text)
    }

    private static let diagnosticRedactionPatterns = [
        #"(?i)[\w.+%'*-]+@[a-z0-9.-]+\.[a-z]{2,}"#,
        #"(?i)\b(?:[0-9a-f]{8}-[0-9a-f]{16}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{24}|[0-9a-f]{40})\b"#,
        #"(?i)\b(?:password|token|scnt|x-apple-id-session-id)\s*[:=]\s*\S+"#,
        #"(?i)/(?:Users|Volumes|private|var|tmp|Applications|Library)/[^\r\n]+"#
    ].compactMap { try? NSRegularExpression(pattern: $0) }

    static func redactSensitiveDiagnostic(_ text: String) -> String {
        diagnosticRedactionPatterns.reduce(text) { result, pattern in
            pattern.stringByReplacingMatches(
                in: result, range: NSRange(result.startIndex..., in: result), withTemplate: "[redacted]"
            )
        }
    }

    var visibleInstallLogs: [String] {
        let logs = installLogs
        guard isPrivacyMode else { return logs }
        if let redactedInstallLogs { return redactedInstallLogs }
        let redacted = logs.map(Self.redactSensitiveDiagnostic)
        redactedInstallLogs = redacted
        return redacted
    }

    public func appendLog(_ line: String) {
        // Keep the rendered history in step with appends and trimming. Other edits
        // to installLogs invalidate it through the property observer.
        var redacted = isPrivacyMode ? redactedInstallLogs : nil
        if installLogs.count >= 1_000 {
            installLogs.removeFirst(100)
            redacted?.removeFirst(100)
        }
        let message = redactDiagnostic(String(line.prefix(4_096)))
        let entry = "[\(Date().formatted(date: .omitted, time: .standard))] \(message)"
        // The message was already masked before adding the local timestamp.
        redacted?.append(entry)
        installLogs.append(entry)
        redactedInstallLogs = redacted
    }
}
