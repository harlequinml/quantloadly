import Darwin
import Foundation

/// Compares a running process with the files on disk. An update that replaces the
/// app in place keeps every path, so only the file behind the process tells them apart.
enum RunningExecutable {
    /// Whether the process still runs a file that has since been replaced at `executable`.
    /// Returns `false` when either side cannot be read.
    static func isReplaced(pid: pid_t, executable: URL) -> Bool {
        var region = proc_regionwithpathinfo()
        let size = Int32(MemoryLayout<proc_regionwithpathinfo>.size)
        // The first mapped region of a process is its main executable.
        guard proc_pidinfo(pid, PROC_PIDREGIONPATHINFO, 0, &region, size) == size else { return false }
        let running = region.prp_vip.vip_vi.vi_stat
        var current = stat()
        guard running.vst_ino != 0, stat(executable.path, &current) == 0 else { return false }
        return running.vst_ino != current.st_ino || running.vst_dev != UInt32(bitPattern: current.st_dev)
    }

    static func hasChildren(pid: pid_t) -> Bool {
        var children = [pid_t](repeating: 0, count: 16)
        return proc_listchildpids(pid, &children, Int32(MemoryLayout<pid_t>.stride * children.count)) > 0
    }
}
