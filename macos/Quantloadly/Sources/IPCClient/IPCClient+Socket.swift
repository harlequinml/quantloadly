import Darwin
import Foundation

extension IPCClient {
    /// The peer of a listening socket is the process that created it. For the background service
    /// that is launchd, which runs as root. Another user cannot pass for either of the two.
    static func isTrustedPeer(_ uid: uid_t) -> Bool {
        uid == Darwin.geteuid() || uid == 0
    }

    static func openUnixSocket(path: String) throws -> Int32 {
        let utf8 = Array(path.utf8)
        guard utf8.count < 104 else {
            throw IPCClientError.socketPathTooLong
        }
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw IPCClientError.connectFailed(errno)
        }

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &addr.sun_path) { rawBuf in
            for (idx, byte) in utf8.enumerated() {
                rawBuf[idx] = byte
            }
            rawBuf[utf8.count] = 0
        }

        let result = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if result != 0 {
            let err = errno
            Darwin.close(fd)
            throw IPCClientError.connectFailed(err)
        }
        var uid: uid_t = 0
        var gid: gid_t = 0
        guard Darwin.getpeereid(fd, &uid, &gid) == 0, isTrustedPeer(uid) else {
            Darwin.close(fd)
            throw IPCClientError.connectFailed(EACCES)
        }
        var enabled: Int32 = 1
        guard Darwin.setsockopt(
            fd, SOL_SOCKET, SO_NOSIGPIPE, &enabled, socklen_t(MemoryLayout<Int32>.size)
        ) == 0 else {
            let err = errno
            Darwin.close(fd)
            throw IPCClientError.connectFailed(err)
        }
        return fd
    }

    static func drainStderr(_ reader: FileHandle) {
        DispatchQueue.global(qos: .utility).async {
            var raw = [UInt8](repeating: 0, count: 32 * 1024)
            while true {
                let count = Darwin.read(reader.fileDescriptor, &raw, raw.count)
                if count < 0 && errno == EINTR { continue }
                if count <= 0 { break }
            }
        }
    }
}
