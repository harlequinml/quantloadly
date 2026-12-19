import AppKit
import Foundation

@main
enum IconMemoryProbe {
    @MainActor
    static func main() async {
        let model = AppViewModel(pendingJobFile: URL(fileURLWithPath: "/dev/null"))
        defer { model.shutdown() }
        await model.bootstrap()
        precondition(model.errorBanner == nil)
        FileHandle.standardOutput.write(Data("ready\n".utf8))
        while let path = readLine() {
            await model.inspectIPA(url: URL(fileURLWithPath: path))
            guard let icon = model.currentAppIcon, let info = model.preflight else {
                fatalError(model.errorBanner ?? "Missing icon")
            }
            precondition(icon.size.width > 0)
            FileHandle.standardOutput.write(Data("\(info.bundleId)\n".utf8))
        }
    }
}
