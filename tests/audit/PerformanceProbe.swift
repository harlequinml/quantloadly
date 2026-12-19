import Foundation

@main
enum PerformanceProbe {
    @MainActor
    static func main() async {
        let model = AppViewModel(pendingJobFile: URL(fileURLWithPath: "/dev/null"))
        defer { model.shutdown() }
        await model.bootstrap()
        precondition(model.profileStatus?.profileVersion == 1 && model.errorBanner == nil)
        for _ in 0..<11 {
            let start = DispatchTime.now().uptimeNanoseconds
            await model.refreshAll()
            print("sync", DispatchTime.now().uptimeNanoseconds - start)
        }
        model.isPrivacyMode = true
        for _ in 0..<11 {
            model.installLogs = []
            let start = DispatchTime.now().uptimeNanoseconds
            for index in 0..<1000 {
                model.appendLog("Step \(index) user@example.org token=sensitive /tmp/demo.ipa")
                precondition(model.visibleInstallLogs.count == index + 1)
            }
            print("logs", DispatchTime.now().uptimeNanoseconds - start)
            precondition(!model.visibleInstallLogs.joined().contains("sensitive"))
        }
    }
}
