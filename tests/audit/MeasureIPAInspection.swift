import Foundation

@main
struct MeasureIPAInspection {
    static func main() async throws {
        let arguments = CommandLine.arguments
        let home = arguments[2]
        let count = Int(arguments[3]) ?? 0
        let client = IPCClient(
            mode: .stdio(executablePath: arguments[1]),
            daemonEnvironment: ["HOME": home, "TMPDIR": home, "PATH": "/usr/bin:/bin"]
        )
        _ = try await client.hello()
        for _ in 0..<count {
            let started = ContinuousClock.now
            let report = try await client.inspectIPA(path: arguments[4])
            precondition(report.iconBase64?.utf8.count == 5_592_408)
            let duration = started.duration(to: .now).components
            print(Double(duration.seconds) * 1e3 + Double(duration.attoseconds) / 1e15)
        }
        await client.disconnect()
    }
}
