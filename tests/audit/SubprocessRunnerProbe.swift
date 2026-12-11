import Foundation

@main
enum SubprocessRunnerProbe {
    static func main() async {
        let runner = SubprocessRunner()
        let failure = await runner.run(
            binaryPath: "/bin/sh",
            arguments: ["-c", "printf 'output'; printf 'diagnostic' >&2; exit 17"],
            timeout: 5
        )
        precondition(failure.status == 17 && !failure.timedOut)
        precondition(String(decoding: failure.stdout, as: UTF8.self) == "output")
        precondition(String(decoding: failure.stderr, as: UTF8.self) == "diagnostic")

        let timeout = await runner.run(binaryPath: "/bin/sleep", arguments: ["30"], timeout: 0.1)
        precondition(timeout.timedOut)
    }
}
