import Foundation

/// Files exchanged with a daemon that launchd started.
///
/// macOS lets the app open a file that the user chose, and a child process may open it too. The
/// background service is a program of its own: macOS would ask again before it may look into
/// Downloads, Desktop or Documents. It therefore gets copies in the app's own folder and writes
/// an exported IPA there. On the same APFS volume a copy takes no time and no space.
struct AgentFiles: Sendable {
    let root: URL

    private func folder(_ name: String) -> URL { root.appendingPathComponent(name, isDirectory: true) }

    /// Copies `paths` and returns where each of them is now.
    func copy(_ paths: [String], for name: String) throws -> [String: String] {
        let manager = FileManager.default
        var copies: [String: String] = [:]
        do {
            for (index, path) in paths.enumerated() where copies[path] == nil {
                let place = folder(name).appendingPathComponent("\(index)", isDirectory: true)
                try manager.createDirectory(
                    at: place, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
                )
                // The daemon may expect a file and would not follow a link out of this folder.
                let source = URL(fileURLWithPath: path).resolvingSymlinksInPath()
                let copy = place.appendingPathComponent(URL(fileURLWithPath: path).lastPathComponent)
                try manager.copyItem(at: source, to: copy)
                copies[path] = copy.path
            }
        } catch {
            remove(name)
            throw error
        }
        return copies
    }

    /// Returns where the daemon has to write an export that belongs at `destination`.
    func prepareExport(to destination: String, for name: String) throws -> String {
        try FileManager.default.createDirectory(
            at: folder(name), withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
        )
        try Data(destination.utf8).write(to: folder(name).appendingPathComponent("destination"), options: .atomic)
        return folder(name).appendingPathComponent("export.ipa").path
    }

    /// Where the export of this job belongs, if the daemon has written one.
    func exportDestination(for name: String) -> URL? {
        guard let data = try? Data(contentsOf: folder(name).appendingPathComponent("destination")),
              FileManager.default.fileExists(atPath: folder(name).appendingPathComponent("export.ipa").path),
              let path = String(data: data, encoding: .utf8) else { return nil }
        return URL(fileURLWithPath: path)
    }

    /// Puts a finished export where the user wanted it. An existing file stays until the new one
    /// is complete.
    func deliverExport(to destination: URL, for name: String) throws {
        let manager = FileManager.default
        let export = folder(name).appendingPathComponent("export.ipa")
        guard manager.fileExists(atPath: destination.path) else {
            return try manager.moveItem(at: export, to: destination)
        }
        let swap = try manager.url(
            for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: destination, create: true
        )
        defer { try? manager.removeItem(at: swap) }
        let copy = swap.appendingPathComponent(destination.lastPathComponent)
        try manager.moveItem(at: export, to: copy)
        _ = try manager.replaceItemAt(destination, withItemAt: copy)
    }

    func remove(_ name: String) { try? FileManager.default.removeItem(at: folder(name)) }

    func removeAll() { try? FileManager.default.removeItem(at: root) }
}

extension AppViewModel {
    var agentFiles: AgentFiles {
        AgentFiles(root: pendingJobFile.deletingLastPathComponent().appendingPathComponent("gui-files", isDirectory: true))
    }

    /// Replaces the user's files in the parameters of a job with copies for the background service.
    func handOverFiles(_ params: [String: Any], jobID: String) async throws -> [String: Any] {
        guard client?.usesBackgroundService == true else { return params }
        var params = params
        var recipe = params["recipe"] as? [String: Any] ?? [:]
        let tweaks = recipe["inject_tweaks"] as? [String] ?? []
        let inputs = ["ipa_path", "p12_path", "mobileprovision_path"]
        let paths = inputs.compactMap { params[$0] as? String } + tweaks
            + [recipe["hooking_runtime_path"] as? String].compactMap(\.self)
        let files = agentFiles
        let copies = try await Task.detached(priority: .userInitiated) { try files.copy(paths, for: jobID) }.value
        for key in inputs {
            if let path = params[key] as? String { params[key] = copies[path] ?? path }
        }
        recipe["inject_tweaks"] = tweaks.map { copies[$0] ?? $0 }
        if let path = recipe["hooking_runtime_path"] as? String { recipe["hooking_runtime_path"] = copies[path] ?? path }
        params["recipe"] = recipe
        if let destination = params["export_path"] as? String {
            params["export_path"] = try files.prepareExport(to: destination, for: jobID)
        }
        return params
    }

    /// Calls `inspect` with a path that the daemon may read.
    func inspectReadable(
        _ path: String, _ inspect: (String) async throws -> PreflightReportDTO
    ) async throws -> PreflightReportDTO {
        guard client?.usesBackgroundService == true else { return try await inspect(path) }
        let files = agentFiles
        let name = "inspection-" + UUID().uuidString
        let copies = try await Task.detached(priority: .userInitiated) { try files.copy([path], for: name) }.value
        defer { Task.detached { files.remove(name) } }
        return try await inspect(copies[path] ?? path)
    }

    /// Moves the export of a finished job to `destination` and then reports the job.
    func deliver(_ note: JobProgressNotification, to destination: URL) {
        // The job counts as running until the file is in place, so the app does not quit before.
        deliveringJobId = note.jobId
        let files = agentFiles
        Task {
            let result = await Task.detached(priority: .userInitiated) {
                Result { try files.deliverExport(to: destination, for: note.jobId) }
            }.value
            files.remove(note.jobId)
            finish(note, export: destination)
            deliveringJobId = nil
            if case .failure(let error) = result {
                finishedJob = nil
                errorBanner = error.localizedDescription
            }
        }
    }
}
