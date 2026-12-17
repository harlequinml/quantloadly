use super::*;

/// Binds a Unix domain socket with `0600` permissions and path length `<= 104` bytes.
pub fn bind_unix_socket(path: &Path) -> Result<UnixListener, QlError> {
    let path_bytes = path.as_os_str().as_encoded_bytes().len();
    if path_bytes >= MAX_UNIX_SOCKET_PATH_BYTES {
        return Err(QlError::new(
            ErrorCode::IpcSocketPathTooLong,
            format!(
                "Unix socket path length {path_bytes} exceeds macOS limit of {MAX_UNIX_SOCKET_PATH_BYTES} bytes"
            ),
            false,
        ));
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(socket_error)?;
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(parent)
        .map_err(socket_error)?;
    let metadata = directory.metadata().map_err(socket_error)?;
    let uid = effective_uid();
    if metadata.uid() != uid || metadata.mode() & 0o022 != 0 {
        return Err(socket_error(
            "socket directory must be owned by the current user and protected from other writers",
        ));
    }
    directory.lock().map_err(socket_error)?;

    match std::fs::symlink_metadata(path) {
        Ok(current) if current.file_type().is_socket() && current.uid() == uid => {
            match StdUnixStream::connect(path) {
                Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(path).map_err(socket_error)?;
                }
                Ok(_) => return Err(socket_error("a daemon is already listening on the socket")),
                Err(err) => return Err(socket_error(err)),
            }
        }
        Ok(_) => {
            return Err(socket_error(
                "refusing to replace an existing non-owned socket or file",
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(socket_error(err)),
    }

    let listener = UnixListener::bind(path).map_err(socket_error)?;
    if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(path);
        return Err(socket_error(error));
    }
    Ok(listener)
}

#[allow(unsafe_code)]
fn effective_uid() -> libc::uid_t {
    // geteuid reads the identity of this process and has no safety preconditions.
    unsafe { libc::geteuid() }
}

pub(super) fn socket_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::IpcProtocolError,
        format!("Unix socket: {error}"),
        false,
    )
}

/// Publishes a stable `run/d.sock` symlink for the GUI, which cannot discover a
/// launchd-generated socket path. Returns `(alias, target)` when created.
pub(super) fn publish_socket_alias(listener: &UnixListener) -> Option<(PathBuf, PathBuf)> {
    let actual = listener.local_addr().ok()?.as_pathname()?.to_path_buf();
    let run_dir = ql_store::app_support_dir().ok()?.join("run");
    let alias = publish_socket_alias_in(&actual, &run_dir)?;
    Some((alias, actual))
}

pub(super) fn publish_socket_alias_in(actual: &Path, run_dir: &Path) -> Option<PathBuf> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(run_dir)
        .ok()?;
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(run_dir)
        .ok()?;
    let metadata = directory.metadata().ok()?;
    if metadata.uid() != effective_uid() || metadata.mode() & 0o022 != 0 {
        return None;
    }
    let alias = run_dir.join("d.sock");
    match std::fs::symlink_metadata(&alias) {
        Ok(current)
            if current.file_type().is_symlink()
                || (current.file_type().is_socket() && current.uid() == effective_uid()) =>
        {
            std::fs::remove_file(&alias).ok()?;
        }
        Ok(_) => return None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    std::os::unix::fs::symlink(actual, &alias).ok()?;
    Some(alias)
}

pub(super) fn remove_socket_alias(alias: &Path, expected_target: &Path) {
    // Only the symlink pointing to our launchd socket is removed.
    if std::fs::symlink_metadata(alias).is_ok_and(|meta| meta.file_type().is_symlink())
        && std::fs::read_link(alias).is_ok_and(|target| target == expected_target)
    {
        let _ = std::fs::remove_file(alias);
    }
}

/// Acquires a pre-bound listening socket from `launchd` via `launch_activate_socket`.
#[allow(unsafe_code)]
pub(super) fn activate_launchd_socket(name: &str) -> Result<UnixListener, QlError> {
    unsafe extern "C" {
        fn launch_activate_socket(
            name: *const libc::c_char,
            fds: *mut *mut libc::c_int,
            cnt: *mut usize,
        ) -> libc::c_int;
    }

    let c_name = std::ffi::CString::new(name).map_err(|e| {
        QlError::new(
            ErrorCode::IpcProtocolError,
            format!("invalid launchd socket name: {e}"),
            false,
        )
    })?;

    let mut fds: *mut libc::c_int = std::ptr::null_mut();
    let mut cnt: usize = 0;

    let rc = unsafe { launch_activate_socket(c_name.as_ptr(), &mut fds, &mut cnt) };
    if rc != 0 || cnt == 0 || fds.is_null() {
        unsafe { libc::free(fds.cast()) };
        return Err(QlError::new(
            ErrorCode::IpcProtocolError,
            format!("launch_activate_socket({name}) failed with errno {rc}"),
            false,
        ));
    }

    let fd = unsafe {
        let (first, rest) = std::slice::from_raw_parts(fds, cnt).split_at(1);
        let first = first[0];
        for &fd in rest {
            if fd >= 0 && fd != first {
                libc::close(fd);
            }
        }
        libc::free(fds.cast());
        if first < 0 {
            return Err(invalid_launchd_socket());
        }
        OwnedFd::from_raw_fd(first)
    };

    adopt_launchd_listener(fd)
}

fn invalid_launchd_socket() -> QlError {
    QlError::new(
        ErrorCode::IpcProtocolError,
        "launchd did not supply a named Unix stream socket",
        false,
    )
}

#[allow(unsafe_code)]
pub(super) fn adopt_launchd_listener(fd: OwnedFd) -> Result<UnixListener, QlError> {
    let raw_fd = fd.as_raw_fd();
    let mut socket_type: libc::c_int = 0;
    let mut type_size = size_of::<libc::c_int>() as libc::socklen_t;
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let mut address_size = size_of::<libc::sockaddr_un>() as libc::socklen_t;
    let valid = unsafe {
        libc::getsockopt(
            raw_fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut socket_type as *mut libc::c_int).cast(),
            &mut type_size,
        ) == 0
            && socket_type == libc::SOCK_STREAM
            && libc::getsockname(
                raw_fd,
                (&mut address as *mut libc::sockaddr_un).cast(),
                &mut address_size,
            ) == 0
            && libc::c_int::from(address.sun_family) == libc::AF_UNIX
            && address.sun_path[0] != 0
    };
    if !valid {
        return Err(invalid_launchd_socket());
    }
    let std_listener = StdUnixListener::from(fd);
    std_listener.set_nonblocking(true).map_err(|e| {
        QlError::new(
            ErrorCode::IpcProtocolError,
            format!("failed to set launchd socket nonblocking: {e}"),
            false,
        )
    })?;

    UnixListener::from_std(std_listener).map_err(|e| {
        QlError::new(
            ErrorCode::IpcProtocolError,
            format!("failed to adopt launchd UnixListener: {e}"),
            false,
        )
    })
}

/// Verifies that the connected Unix socket peer has the same effective UID as this daemon.
#[allow(unsafe_code)]
pub(super) fn verify_peer_uid(stream: &UnixStream) -> Result<(), QlError> {
    let fd = stream.as_raw_fd();
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    let rc = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
    if rc != 0 {
        return Err(QlError::new(
            ErrorCode::IpcUnauthorizedPeer,
            "failed to read peer credentials via getpeereid",
            false,
        ));
    }

    let my_uid = unsafe { libc::geteuid() };
    if uid != my_uid {
        return Err(QlError::new(
            ErrorCode::IpcUnauthorizedPeer,
            format!("rejected IPC peer with mismatched UID {uid}"),
            false,
        ));
    }
    Ok(())
}
