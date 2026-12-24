import Darwin

/// When a process started. Two copies of the helper compare it to agree on the one that stays.
struct ProcessStart: Comparable {
    let seconds: UInt64
    let microseconds: UInt64
    let pid: pid_t

    /// `nil` when the process has exited or cannot be inspected.
    init?(pid: pid_t) {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size else { return nil }
        seconds = info.pbi_start_tvsec
        microseconds = info.pbi_start_tvusec
        self.pid = pid
    }

    static func < (lhs: Self, rhs: Self) -> Bool {
        (lhs.seconds, lhs.microseconds, lhs.pid) < (rhs.seconds, rhs.microseconds, rhs.pid)
    }

    /// Whether one of `others` started before `pid`.
    static func isAnyEarlier(_ others: [pid_t], than pid: pid_t) -> Bool {
        guard let own = ProcessStart(pid: pid) else { return !others.isEmpty }
        return others.contains { other in ProcessStart(pid: other).map { $0 < own } ?? false }
    }
}
