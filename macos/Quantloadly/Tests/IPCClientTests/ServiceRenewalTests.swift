import Foundation
@testable import QuantloadlyDesktop
import QuantloadlyIPC
import ServiceManagement
import Testing

/// Stands in for macOS: a service, its launchd job and the record of who registered it.
private final class FakeService {
    struct Refusal: Error {}
    var status: SMAppService.Status
    var recorded: String?
    var userAgentIsOutdated = false
    /// How many more times launchd still lists the job after the service was unregistered.
    var checksUntilRemoved = 0
    var refusedRegistrations = 0
    var refusesToUnregister = false
    var refusesUserAgent = false
    var isLoaded: Bool
    var calls: [String] = []

    init(_ status: SMAppService.Status, recorded: String?) {
        self.status = status
        self.recorded = recorded
        isLoaded = status == .enabled
    }

    var renewal: ServiceRenewal {
        ServiceRenewal(
            label: "test",
            copy: "2.0 /Applications/Quantloadly.app",
            recordedCopy: { self.recorded },
            record: { self.recorded = $0; self.calls.append($0) },
            status: { self.status },
            isUserAgentOutdated: { self.userAgentIsOutdated },
            unregister: {
                self.calls.append("unregister")
                if self.refusesToUnregister { throw Refusal() }
                self.status = .notRegistered
            },
            isLoaded: {
                if self.status != .enabled, self.isLoaded {
                    self.checksUntilRemoved -= 1
                    self.isLoaded = self.checksUntilRemoved >= 0
                }
                return self.isLoaded
            },
            register: {
                self.calls.append(self.isLoaded ? "register too early" : "register")
                self.refusedRegistrations -= 1
                if self.refusedRegistrations >= 0 { throw Refusal() }
                self.status = .enabled
                self.isLoaded = true
            },
            installUserAgent: {
                self.calls.append("user agent")
                if self.refusesUserAgent { throw Refusal() }
                self.userAgentIsOutdated = false
            },
            interval: 0
        )
    }
}

@Suite("Services after an update")
struct ServiceRenewalTests {
    private let copy = "2.0 /Applications/Quantloadly.app"
    private let unfinished = ServiceRenewal.unfinished

    @Test
    func servicesOfAnotherCopyAreRegisteredAgain() {
        // Versions before 1.2.4 recorded nothing.
        for recorded in [nil, "1.0 /Applications/Quantloadly.app", "2.0 /Users/me/Downloads/Quantloadly.app", unfinished] {
            let service = FakeService(.enabled, recorded: recorded)
            service.checksUntilRemoved = 3
            service.refusedRegistrations = 2
            service.renewal.run()
            #expect(service.calls == [unfinished, "unregister", "register", "register", "register", copy])
            #expect(service.status == .enabled)

            service.calls = []
            service.renewal.run()
            #expect(service.calls.isEmpty, "The next launch has nothing to do")
        }
    }

    @Test
    func servicesThatTheUserRemovedStayRemoved() {
        for status in [SMAppService.Status.notRegistered, .notFound, .requiresApproval] {
            for recorded in [nil, copy, "1.0 /Applications/Quantloadly.app"] {
                #expect(FakeService(status, recorded: recorded).renewal.step == .none)
            }
        }
        // Turned off in System Settings after a renewal that did not finish.
        #expect(FakeService(.requiresApproval, recorded: unfinished).renewal.step == .none)
    }

    @Test
    func anInterruptedRenewalIsFinishedByTheNextLaunch() {
        let service = FakeService(.notRegistered, recorded: unfinished)
        service.renewal.run()
        #expect(service.calls == [unfinished, "register", copy])
        #expect(service.status == .enabled)
    }

    @Test
    func aServiceThatCannotBeUnregisteredIsLeftRunning() {
        let service = FakeService(.enabled, recorded: nil)
        service.refusesToUnregister = true
        service.renewal.run()
        #expect(service.calls == [unfinished, "unregister"])
        #expect(service.isLoaded)
        #expect(service.renewal.step == .unregisterAndRegister)
    }

    @Test
    func aServiceIsNotRegisteredWhileItsOldJobIsLoaded() {
        let service = FakeService(.enabled, recorded: nil)
        service.checksUntilRemoved = .max
        service.renewal.run()
        #expect(service.calls == [unfinished, "unregister"])
        #expect(service.renewal.step == .register, "The next launch finishes the renewal")
    }

    @Test
    func aUserAgentReplacesAServiceThatMacOSRefuses() {
        let service = FakeService(.enabled, recorded: nil)
        service.refusedRegistrations = .max
        service.refusesUserAgent = true
        service.renewal.run()
        #expect(service.calls.last == "user agent")
        #expect(service.renewal.step == .register, "The next launch tries again")

        service.refusesUserAgent = false
        service.renewal.run()
        #expect(service.calls.suffix(2) == ["user agent", copy])
        #expect(service.renewal.step == .none)
    }

    @Test
    func anOutdatedUserAgentIsReplacedInPlace() {
        // Registering the service as well would leave two jobs with the same label.
        let service = FakeService(.notRegistered, recorded: "1.0 /Applications/Quantloadly.app")
        service.userAgentIsOutdated = true
        service.renewal.run()
        #expect(service.calls == [unfinished, "user agent", copy])
    }

    @Test @MainActor
    func theAgentIsLeftAloneWhileItMayRunASavedJob() async throws {
        let job = FileManager.default.temporaryDirectory.appendingPathComponent("ql-job-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: job) }
        for hasSavedJob in [false, true] {
            if hasSavedJob { try Data(UUID().uuidString.utf8).write(to: job) }
            let model = AppViewModel(pendingJobFile: job)
            // No daemon answers here, so only a renewal replaces the connection.
            let agent = IPCClient(mode: .unixSocket(path: job.path + ".sock"))
            model.client = agent
            var renewals = 0
            await model.bootstrap { renewals += 1; return true }
            #expect(renewals == (hasSavedJob ? 0 : 1))
            #expect((model.client === agent) == hasSavedJob)
        }
    }

    @Test
    func onlyTheInstalledAppChangesServices() async {
        for kind in LaunchAgentKind.allCases {
            #expect(LaunchAgentManager.renewal(of: kind) == nil)
            #expect(await !LaunchAgentManager.startRenewal(of: kind))
        }
    }
}
