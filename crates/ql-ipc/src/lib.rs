//! JSON-RPC 2.0 NDJSON IPC server supporting Unix domain sockets (`0600` + `LOCAL_PEERCRED`),
//! `launchd` socket activation (`launch_activate_socket`), and `--stdio` fallback.

mod jobs;
mod two_factor;
use jobs::{JobProgress, JobStatus};

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdUnixListener, UnixStream as StdUnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ql_types::{ErrorCode, MAX_UNIX_SOCKET_PATH_BYTES, PROTOCOL_VERSION, QlError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

/// JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    #[serde(
        default,
        deserialize_with = "deserialize_request_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

fn deserialize_request_id<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

/// JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcErrorObject>,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcErrorObject {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<QlError>,
}

/// JSON-RPC 2.0 server-to-client notification envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcNotification {
    pub jsonrpc: &'static str,
    pub method: String,
    pub params: Value,
}

/// Server configuration for `quantloadlyd serve`.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub transport: TransportMode,
    pub idle_timeout: Duration,
    pub daemon_version: String,
}

/// Supported IPC transport modes.
#[derive(Debug, Clone)]
pub enum TransportMode {
    Stdio,
    UnixSocket(PathBuf),
    LaunchdSocket(String),
}

impl TransportMode {
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::UnixSocket(_) => "unix_socket",
            Self::LaunchdSocket(_) => "launchd_socket",
        }
    }
}

struct ServerState {
    transport_label: &'static str,
    daemon_version: String,
    active_clients: AtomicUsize,
    jobs: Mutex<HashMap<String, CancellationToken>>,
    pending_2fa: two_factor::Challenges,
    store: Arc<ql_store::StateStore>,
    activity_notify: Notify,
}

impl ServerState {
    fn new(
        transport_label: &'static str,
        daemon_version: String,
        store: Arc<ql_store::StateStore>,
    ) -> Self {
        Self {
            transport_label,
            daemon_version,
            active_clients: AtomicUsize::new(0),
            jobs: Mutex::new(HashMap::new()),
            pending_2fa: two_factor::Challenges::default(),
            store,
            activity_notify: Notify::new(),
        }
    }

    async fn register_job(&self, id: &str) -> Result<CancellationToken, QlError> {
        let mut jobs = self.jobs.lock().await;
        check_job_capacity(jobs.len())?;
        let token = CancellationToken::new();
        jobs.insert(id.to_owned(), token.clone());
        self.activity_notify.notify_one();
        Ok(token)
    }

    async fn register_tracked_job(&self, id: &str) -> Result<Option<CancellationToken>, QlError> {
        if self.store.job_status::<JobStatus>(id)?.is_some() {
            return Ok(None);
        }
        let mut jobs = self.jobs.lock().await;
        if jobs.contains_key(id) {
            return Ok(None);
        }
        check_job_capacity(jobs.len())?;
        if !self.store.reserve_job_status(id, &JobStatus::queued())? {
            return Ok(None);
        }
        let token = CancellationToken::new();
        jobs.insert(id.to_owned(), token.clone());
        self.activity_notify.notify_one();
        Ok(Some(token))
    }

    async fn is_idle(&self) -> bool {
        self.active_clients.load(Ordering::SeqCst) == 0
            && self.jobs.lock().await.is_empty()
            && self.pending_2fa.is_empty().await
    }
}

/// Runs the IPC server according to `config`.
pub async fn run_server(config: ServerConfig) -> Result<(), QlError> {
    let store = ql_store::StateStore::open_default()?;
    ql_core::sweep_managed_inputs(&store);
    run_server_with_store(config, store).await
}

async fn run_server_with_store(
    config: ServerConfig,
    store: ql_store::StateStore,
) -> Result<(), QlError> {
    let state = Arc::new(ServerState::new(
        config.transport.label(),
        config.daemon_version.clone(),
        Arc::new(store),
    ));

    match config.transport {
        TransportMode::Stdio => {
            info!(transport = "stdio", "starting quantloadlyd IPC server");
            let stdin = tokio::io::stdin();
            let stdout = tokio::io::stdout();
            handle_connection(stdin, stdout, Arc::clone(&state)).await;
            for job in state.jobs.lock().await.values() {
                job.cancel();
            }
            if tokio::time::timeout(WRITE_TIMEOUT, async {
                while !state.jobs.lock().await.is_empty() {
                    state.activity_notify.notified().await;
                }
            })
            .await
            .is_err()
            {
                warn!("background cleanup exceeded the stdio shutdown deadline");
            }
            Ok(())
        }
        TransportMode::UnixSocket(path) => {
            let listener = bind_unix_socket(&path)?;
            info!(
                transport = "unix_socket",
                idle_timeout_secs = config.idle_timeout.as_secs(),
                "starting quantloadlyd IPC server"
            );
            let socket = std::fs::symlink_metadata(&path).map_err(socket_error)?;
            let res = serve_unix_listener(&listener, state, config.idle_timeout).await;
            if std::fs::symlink_metadata(&path)
                .is_ok_and(|current| current.dev() == socket.dev() && current.ino() == socket.ino())
            {
                let _ = std::fs::remove_file(&path);
            }
            res
        }
        TransportMode::LaunchdSocket(name) => {
            let listener = activate_launchd_socket(&name)?;
            let alias = publish_socket_alias(&listener);
            info!(
                transport = "launchd_socket",
                socket_name = %name,
                idle_timeout_secs = config.idle_timeout.as_secs(),
                "starting quantloadlyd IPC server"
            );
            let result = serve_unix_listener(&listener, state, config.idle_timeout).await;
            if let Some(alias) = alias {
                remove_socket_alias(&alias);
            }
            result
        }
    }
}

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

fn socket_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::IpcProtocolError,
        format!("Unix socket: {error}"),
        false,
    )
}

/// Publishes a stable `run/d.sock` symlink for the GUI, which cannot discover a
/// launchd-generated socket path. Returns the alias path when it was created.
fn publish_socket_alias(listener: &UnixListener) -> Option<PathBuf> {
    let actual = listener.local_addr().ok()?.as_pathname()?.to_path_buf();
    let run_dir = ql_store::app_support_dir().ok()?.join("run");
    publish_socket_alias_in(&actual, &run_dir)
}

fn publish_socket_alias_in(actual: &Path, run_dir: &Path) -> Option<PathBuf> {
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

fn remove_socket_alias(alias: &Path) {
    // Only the symlink is removed; the launchd-owned socket is never touched.
    if std::fs::symlink_metadata(alias).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let _ = std::fs::remove_file(alias);
    }
}

/// Acquires a pre-bound listening socket from `launchd` via `launch_activate_socket`.
#[allow(unsafe_code)]
fn activate_launchd_socket(name: &str) -> Result<UnixListener, QlError> {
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
fn adopt_launchd_listener(fd: OwnedFd) -> Result<UnixListener, QlError> {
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
fn verify_peer_uid(stream: &UnixStream) -> Result<(), QlError> {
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

async fn serve_unix_listener(
    listener: &UnixListener,
    state: Arc<ServerState>,
    idle_timeout: Duration,
) -> Result<(), QlError> {
    loop {
        let idle_sleep = tokio::time::sleep(idle_timeout);
        tokio::pin!(idle_sleep);

        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _addr)) => {
                        if state.active_clients.load(Ordering::SeqCst) >= MAX_ACTIVE_CLIENTS {
                            continue;
                        }
                        if let Err(err) = verify_peer_uid(&stream) {
                            warn!(error = %err, "rejecting unauthorized IPC connection");
                            continue;
                        }
                        let st = Arc::clone(&state);
                        st.active_clients.fetch_add(1, Ordering::SeqCst);
                        st.activity_notify.notify_one();
                        tokio::spawn(async move {
                            let (reader, writer) = stream.into_split();
                            handle_connection(reader, writer, Arc::clone(&st)).await;
                            st.active_clients.fetch_sub(1, Ordering::SeqCst);
                            st.activity_notify.notify_one();
                        });
                    }
                    Err(e) => {
                        warn!(error = %e, "IPC accept error");
                    }
                }
            }
            () = &mut idle_sleep => {
                if state.is_idle().await {
                    info!("idle timeout reached with no active clients or jobs; exiting cleanly");
                    return Ok(());
                }
            }
            () = state.activity_notify.notified() => {
                // Reset idle timer whenever clients or jobs change state.
            }
        }
    }
}

const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_ACTIVE_CLIENTS: usize = 32;
fn check_job_capacity(count: usize) -> Result<(), QlError> {
    if count >= MAX_ACTIVE_JOBS {
        return Err(QlError::new(
            ErrorCode::IpcProtocolError,
            "The daemon is already running too many jobs",
            true,
        ));
    }
    Ok(())
}

const MAX_ACTIVE_JOBS: usize = 16;
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

async fn read_request_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    frame: &mut Vec<u8>,
) -> std::io::Result<usize> {
    frame.clear();
    let read = reader
        .take((MAX_REQUEST_BYTES + 2) as u64)
        .read_until(b'\n', frame)
        .await?;
    if frame.last() == Some(&b'\n') {
        frame.pop();
        if frame.last() == Some(&b'\r') {
            frame.pop();
        }
    }
    if frame.len() > MAX_REQUEST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request exceeds 1 MiB",
        ));
    }
    Ok(read)
}

async fn handle_connection<R, W>(reader: R, mut writer: W, state: Arc<ServerState>)
where
    R: tokio::io::AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel::<String>(128);
    let input_closed = CancellationToken::new();
    let writer_close = input_closed.clone();
    let mut writer_task = tokio::spawn(async move {
        loop {
            let line = if rx.is_closed() {
                rx.recv().await
            } else {
                tokio::select! {
                    biased;
                    () = writer_close.cancelled() => {
                        rx.close();
                        rx.recv().await
                    }
                    next = rx.recv() => next,
                }
            };
            let Some(line) = line else { break };
            let write = async {
                writer.write_all(line.as_bytes()).await?;
                writer.write_all(b"\n").await?;
                writer.flush().await
            };
            if !matches!(tokio::time::timeout(WRITE_TIMEOUT, write).await, Ok(Ok(()))) {
                break;
            }
        }
    });

    let mut reader = BufReader::new(reader);
    let mut frame = Vec::new();
    loop {
        let read = tokio::select! {
            read = read_request_frame(&mut reader, &mut frame) => read,
            _ = &mut writer_task => return,
        };
        match read {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                let response = error_response(
                    Value::Null,
                    -32600,
                    "IPC frame exceeds 1 MiB",
                    ErrorCode::IpcProtocolError,
                );
                if let Ok(encoded) = serde_json::to_string(&response) {
                    let _ = tx.send(encoded).await;
                }
                break;
            }
            Err(_) => break,
        }
        if frame.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let req: RpcRequest = match serde_json::from_slice(&frame) {
            Ok(r) => r,
            Err(e) => {
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(RpcErrorObject {
                        code: -32700,
                        message: format!("parse error: {e}"),
                        data: Some(QlError::new(
                            ErrorCode::IpcProtocolError,
                            "invalid JSON-RPC payload",
                            false,
                        )),
                    }),
                };
                if let Ok(encoded) = serde_json::to_string(&resp) {
                    let _ = tx.send(encoded).await;
                }
                continue;
            }
        };

        let response = dispatch_request(req, Arc::clone(&state), tx.clone()).await;
        if let Some(resp) = response
            && let Ok(encoded) = serde_json::to_string(&resp)
            && tx.send(encoded).await.is_err()
        {
            break;
        }
    }

    input_closed.cancel();
    drop(tx);
    let _ = writer_task.await;
}

async fn dispatch_request(
    req: RpcRequest,
    state: Arc<ServerState>,
    tx: mpsc::Sender<String>,
) -> Option<RpcResponse> {
    if req.jsonrpc != "2.0" {
        return Some(error_response(
            req.id.unwrap_or(Value::Null),
            -32600,
            "invalid jsonrpc version",
            ErrorCode::IpcProtocolError,
        ));
    }

    let id = req.id?;
    if !(id.is_string() || id.is_number() || id.is_null()) {
        return Some(error_response(
            Value::Null,
            -32600,
            "invalid request id",
            ErrorCode::IpcProtocolError,
        ));
    }

    match req.method.as_str() {
        "daemon.hello" => Some(ok_response(
            id,
            json!({
                "protocol": PROTOCOL_VERSION,
                "version": state.daemon_version,
                "pid": std::process::id(),
                "transport": state.transport_label,
                "supports_job_status": true,
                "supports_anisette_server_lists": true,
            }),
        )),
        "daemon.ping" => {
            let ts_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            Some(ok_response(id, json!({ "ok": true, "ts_ms": ts_ms })))
        }
        "devices.list" => {
            use ql_device::{ConnectionKind, DeviceService, DeviceSummary, local_mac};
            let svc = ql_device::IdeviceService::new();
            let (mut devices, device_error) = match svc.list_devices().await {
                Ok(devices) => (devices, None),
                Err(error) => (Vec::new(), Some(error)),
            };
            if let Some(mac_udid) = local_mac::local_mac_udid() {
                devices.push(DeviceSummary {
                    udid: mac_udid,
                    name: "This Mac (Apple Silicon)".to_owned(),
                    product_type: Some("Mac".to_owned()),
                    ios_version: Some("macOS".to_owned()),
                    architecture: Some("arm64".to_owned()),
                    connection: ConnectionKind::LocalMac,
                    paired: true,
                    developer_mode_enabled: Some(true),
                });
            }
            Some(ok_response(
                id,
                json!({ "devices": devices, "device_error": device_error }),
            ))
        }
        "devices.apps.list" => {
            use ql_device::{DeviceService, local_mac};
            let Some(udid) = req.params.get("udid").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: udid",
                    ErrorCode::IpcProtocolError,
                ));
            };
            if local_mac::local_mac_udid().as_deref() == Some(udid) {
                let apps = local_mac::list_wrapped_ios_apps(Path::new("/Applications"));
                return Some(ok_response(id, json!({ "apps": apps })));
            }
            let svc = ql_device::IdeviceService::new();
            match svc.list_installed_apps(udid).await {
                Ok(apps) => Some(ok_response(id, json!({ "apps": apps }))),
                Err(err) => Some(domain_error_response(id, -32010, err)),
            }
        }
        "devices.pairing.export" => {
            use base64::Engine;
            use ql_device::DeviceService;
            let Some(udid) = req.params.get("udid").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: udid",
                    ErrorCode::IpcProtocolError,
                ));
            };
            if req.params.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Some(error_response(
                    id,
                    -32602,
                    "Pairing export requires explicit confirmation",
                    ErrorCode::IpcProtocolError,
                ));
            }
            let svc = ql_device::IdeviceService::new();
            match svc.export_pairing_file(udid).await {
                Ok(bytes) => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                    Some(ok_response(id, json!({ "pairing_base64": b64 })))
                }
                Err(err) => Some(domain_error_response(id, -32010, err)),
            }
        }
        "devices.pairing.inject" => {
            use base64::Engine;
            use ql_device::DeviceService;
            let (Some(udid), Some(bundle_id), Some(remote_path), Some(data_b64)) = (
                req.params.get("udid").and_then(Value::as_str),
                req.params.get("bundle_id").and_then(Value::as_str),
                req.params.get("remote_path").and_then(Value::as_str),
                req.params.get("data_base64").and_then(Value::as_str),
            ) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required params: udid, bundle_id, remote_path, data_base64",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let bytes = match base64::engine::general_purpose::STANDARD.decode(data_b64) {
                Ok(b) => b,
                Err(e) => {
                    return Some(error_response(
                        id,
                        -32602,
                        &format!("invalid base64: {e}"),
                        ErrorCode::IpcProtocolError,
                    ));
                }
            };
            let svc = ql_device::IdeviceService::new();
            match svc
                .inject_pairing_file(udid, bundle_id, remote_path, &bytes)
                .await
            {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32010, err)),
            }
        }
        "accounts.remove" | "accounts.signOut" => {
            let Some(apple_id) = req.params.get("apple_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: apple_id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            state.pending_2fa.remove_account(apple_id).await;
            let result = if req.method == "accounts.signOut" {
                ql_core::sign_out_account(&state.store, apple_id)
            } else {
                ql_core::remove_account(&state.store, apple_id)
            };
            match result {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "apps.setAutoRefresh" => {
            let (Some(app_id), Some(enabled)) = (
                req.params.get("id").and_then(Value::as_str),
                req.params.get("enabled").and_then(Value::as_bool),
            ) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required params: id, enabled",
                    ErrorCode::IpcProtocolError,
                ));
            };
            match state.store.set_managed_app_auto_refresh(app_id, enabled) {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "apps.remove" => {
            let Some(app_id) = req.params.get("id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            match ql_core::remove_managed_app(&state.store, app_id) {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "anisette.reset" => match state.store.delete_setting("anisette_v3_state") {
            Ok(()) => Some(ok_response(id, json!({ "ok": true, "reset_state": true }))),
            Err(err) => Some(domain_error_response(id, -32030, err)),
        },
        "device.syslog.start" => {
            let Some(udid) = req.params.get("udid").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: udid",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let stream_id = Uuid::new_v4().to_string();
            let cancel = match state.register_job(&stream_id).await {
                Ok(cancel) => cancel,
                Err(error) => return Some(domain_error_response(id, -32060, error)),
            };

            let udid_owned = udid.to_owned();
            let sid_bg = stream_id.clone();
            let state_bg = Arc::clone(&state);
            let tx_bg = tx.clone();
            tokio::spawn(async move {
                let (line_tx, mut line_rx) = mpsc::channel::<String>(256);
                let svc = ql_device::IdeviceService::new();
                let cancel_relay = cancel.clone();
                let relay_task = tokio::spawn(async move {
                    tokio::select! {
                        () = cancel_relay.cancelled() => Ok(()),
                        result = svc.stream_syslog(&udid_owned, line_tx, cancel_relay.clone()) => result,
                    }
                });
                loop {
                    let line = tokio::select! {
                        () = tx_bg.closed() => break,
                        () = cancel.cancelled() => break,
                        next = line_rx.recv() => next,
                    };
                    let Some(line) = line else { break };
                    let notif = RpcNotification {
                        jsonrpc: "2.0",
                        method: "device.syslog".to_owned(),
                        params: json!({ "stream_id": sid_bg, "line": line }),
                    };
                    if let Ok(encoded) = serde_json::to_string(&notif) {
                        tokio::select! {
                            () = cancel.cancelled() => break,
                            result = tx_bg.send(encoded) => {
                                if result.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                cancel.cancel();
                let _ = relay_task.await;
                state_bg.jobs.lock().await.remove(&sid_bg);
                state_bg.activity_notify.notify_one();
            });
            Some(ok_response(id, json!({ "stream_id": stream_id })))
        }
        "device.syslog.stop" => {
            let Some(stream_id) = req.params.get("stream_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: stream_id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            if let Some(tok) = state.jobs.lock().await.get(stream_id) {
                tok.cancel();
            }
            Some(ok_response(id, json!({ "ok": true })))
        }
        "ipa.inspect" => {
            let Some(path_str) = req.params.get("path").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: path",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let ignore = req
                .params
                .get("ignore_preflight_errors")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match ql_core::inspect_ipa(PathBuf::from(path_str), ignore).await {
                Ok(report) => Some(ok_response(id, json!(report))),
                Err(err) => Some(domain_error_response(id, -32020, err)),
            }
        }
        "job.start" => {
            let job_id = match jobs::request_id(&req.params) {
                Ok(id) => id,
                Err(err) => return Some(domain_error_response(id, -32602, err)),
            };
            if matches!(state.store.job_status::<JobStatus>(&job_id), Ok(Some(_))) {
                return Some(ok_response(id, json!({ "job_id": job_id })));
            }
            let job_req: ql_core::JobRequest = match serde_json::from_value(req.params) {
                Ok(r) => r,
                Err(e) => {
                    return Some(error_response(
                        id,
                        -32602,
                        &format!("invalid job.start params: {e}"),
                        ErrorCode::IpcProtocolError,
                    ));
                }
            };
            if let Err(error) = job_req.validate() {
                return Some(domain_error_response(id, -32602, error));
            }
            let cancel = match state.register_tracked_job(&job_id).await {
                Ok(Some(cancel)) => cancel,
                Ok(None) => return Some(ok_response(id, json!({ "job_id": job_id }))),
                Err(error) => return Some(domain_error_response(id, -32060, error)),
            };

            let job_id_bg = job_id.clone();
            let state_bg = Arc::clone(&state);
            tokio::spawn(async move {
                let svc = ql_device::IdeviceService::new();
                let (progress, callback) =
                    JobProgress::new(&job_id_bg, &tx, Some(state_bg.store.clone()));
                let result =
                    ql_core::run_sideload_job(job_req, &state_bg.store, &svc, callback, cancel)
                        .await;
                progress.finish(result.map(|_| ())).await;
                state_bg.jobs.lock().await.remove(&job_id_bg);
                state_bg.activity_notify.notify_one();
            });
            Some(ok_response(id, json!({ "job_id": job_id })))
        }
        "job.status" => {
            let Some(job_id) = req.params.get("job_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing job_id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            match state.store.job_status::<JobStatus>(job_id) {
                Ok(Some(status)) => Some(ok_response(
                    id,
                    status.response(job_id, state.jobs.lock().await.contains_key(job_id)),
                )),
                Ok(None) => Some(error_response(
                    id,
                    -32060,
                    "The job has no saved status",
                    ErrorCode::JobNotFound,
                )),
                Err(error) => Some(domain_error_response(id, -32060, error)),
            }
        }
        "settings.get" => match load_settings(&state.store) {
            Ok(settings) => {
                use ql_anisette::AnisetteMode::{Auto, Iloader, Jkcoxson, Sidestore};
                let mut wire = json!(settings);
                wire["anisette_server_lists"] = json!({
                    "auto": settings.anisette_servers(Auto),
                    "sidestore": settings.anisette_servers(Sidestore),
                    "jkcoxson": settings.anisette_servers(Jkcoxson),
                    "iloader": settings.anisette_servers(Iloader),
                });
                Some(ok_response(id, wire))
            }
            Err(err) => Some(domain_error_response(id, -32030, err)),
        },
        "settings.set" => {
            let settings: ql_core::AppSettings = match serde_json::from_value(req.params.clone()) {
                Ok(s) => s,
                Err(e) => {
                    return Some(error_response(
                        id,
                        -32602,
                        &format!("invalid settings: {e}"),
                        ErrorCode::IpcProtocolError,
                    ));
                }
            };
            match state
                .store
                .save_app_settings(&settings, settings.auto_refresh_enabled)
            {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "accounts.list" => match state.store.list_accounts() {
            Ok(accounts) => Some(ok_response(id, json!({ "accounts": accounts }))),
            Err(err) => Some(domain_error_response(id, -32030, err)),
        },
        "accounts.add" => {
            let acct: ql_store::AccountRecord = match serde_json::from_value(req.params.clone()) {
                Ok(a) => a,
                Err(e) => {
                    return Some(error_response(
                        id,
                        -32602,
                        &format!("invalid account record: {e}"),
                        ErrorCode::IpcProtocolError,
                    ));
                }
            };
            match state.store.upsert_account(&acct) {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "accounts.teams" => {
            let Some(apple_id) = req.params.get("apple_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing Apple ID",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(error) => return Some(domain_error_response(id, -32030, error)),
            };
            match ql_core::list_developer_teams(&state.store, &settings, apple_id).await {
                Ok(teams) => Some(ok_response(id, json!({ "teams": teams }))),
                Err(error) => Some(domain_error_response(id, -32040, error)),
            }
        }
        "accounts.login" => {
            let (Some(apple_id), Some(password)) = (
                req.params.get("apple_id").and_then(Value::as_str),
                req.params.get("password").and_then(Value::as_str),
            ) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required params: apple_id, password",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let save_password = req
                .params
                .get("save_password")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let prefer_sms = req
                .params
                .get("prefer_sms")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let pw = ql_types::SecretString::new(password.to_owned());
            match ql_core::start_apple_login(
                &state.store,
                &settings,
                apple_id,
                &pw,
                save_password,
                prefer_sms,
            )
            .await
            {
                Ok(ql_apple::gsa::LoginOutcome::Authenticated(sess)) => {
                    match ql_core::finalize_authenticated_session(&state.store, &settings, sess)
                        .await
                    {
                        Ok(acct) => Some(ok_response(
                            id,
                            json!({ "status": "authenticated", "account": acct }),
                        )),
                        Err(err) => Some(domain_error_response(id, -32040, err)),
                    }
                }
                Ok(ql_apple::gsa::LoginOutcome::NeedsTwoFactor(pending)) => {
                    let sid = Uuid::new_v4().to_string();
                    let method = pending.method;
                    let trusted_phones = pending.trusted_phones.clone();
                    let selected_phone_id = pending.selected_phone_id;
                    let selected_phone_mode = pending.selected_phone_mode.clone();
                    if !state.pending_2fa.add(sid.clone(), *pending).await {
                        return Some(error_response(
                            id,
                            -32040,
                            "Too many pending 2FA challenges",
                            ErrorCode::AppleTwoFactorFailed,
                        ));
                    }
                    Some(ok_response(
                        id,
                        json!({
                            "status": "needs_2fa",
                            "session_id": sid,
                            "method": method,
                            "trusted_phones": trusted_phones,
                            "selected_phone_id": selected_phone_id,
                            "selected_phone_mode": selected_phone_mode,
                        }),
                    ))
                }
                Err(err) => Some(domain_error_response(id, -32040, err)),
            }
        }
        "accounts.cancel2fa" => {
            let Some(session_id) = req.params.get("session_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: session_id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            state.pending_2fa.cancel(session_id).await;
            Some(ok_response(id, json!({ "ok": true })))
        }
        "accounts.requestSms2fa" => {
            let Some(session_id) = req.params.get("session_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: session_id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let phone_id = req.params.get("phone_id").and_then(Value::as_u64);
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let Some((mut pending, cancelled)) = state.pending_2fa.start(session_id).await else {
                return Some(error_response(
                    id,
                    -32040,
                    "2FA session expired or not found; please sign in again",
                    ErrorCode::AppleSessionExpired,
                ));
            };
            let result = tokio::select! {
                biased;
                () = cancelled.cancelled() => Err(two_factor::expired()),
                result = ql_core::request_apple_sms_2fa(&state.store, &settings, &mut pending, phone_id) => result,
            };
            match result {
                Ok(()) => {
                    let method = pending.method;
                    let trusted_phones = pending.trusted_phones.clone();
                    let selected_phone_id = pending.selected_phone_id;
                    let selected_phone_mode = pending.selected_phone_mode.clone();
                    state.pending_2fa.finish(session_id, Some(pending)).await;
                    Some(ok_response(
                        id,
                        json!({
                            "status": "needs_2fa",
                            "session_id": session_id,
                            "method": method,
                            "trusted_phones": trusted_phones,
                            "selected_phone_id": selected_phone_id,
                            "selected_phone_mode": selected_phone_mode,
                        }),
                    ))
                }
                Err(err) => {
                    state.pending_2fa.finish(session_id, Some(pending)).await;
                    Some(domain_error_response(id, -32040, err))
                }
            }
        }
        "accounts.submit2fa" => {
            let (Some(session_id), Some(code)) = (
                req.params.get("session_id").and_then(Value::as_str),
                req.params.get("code").and_then(Value::as_str),
            ) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required params: session_id, code",
                    ErrorCode::IpcProtocolError,
                ));
            };
            if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
                return Some(error_response(
                    id,
                    -32602,
                    "Enter a 6-digit verification code",
                    ErrorCode::AppleTwoFactorFailed,
                ));
            }
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let Some((pending, cancelled)) = state.pending_2fa.start(session_id).await else {
                return Some(error_response(
                    id,
                    -32040,
                    "2FA session expired or not found; please sign in again",
                    ErrorCode::AppleSessionExpired,
                ));
            };
            let result = tokio::select! {
                biased;
                () = cancelled.cancelled() => Err(two_factor::expired()),
                result = ql_core::complete_apple_2fa(&state.store, &settings, &pending, code) => result,
            };
            match result {
                Ok(acct) => {
                    state.pending_2fa.cancel(session_id).await;
                    Some(ok_response(
                        id,
                        json!({ "status": "authenticated", "account": acct }),
                    ))
                }
                Err(err) => {
                    state.pending_2fa.finish(session_id, None).await;
                    Some(domain_error_response(id, -32040, err))
                }
            }
        }
        "apps.list" => match state.store.list_managed_apps() {
            Ok(apps) => {
                let local_udid = ql_device::local_mac::local_mac_udid();
                let ios_apps: Vec<_> = apps
                    .into_iter()
                    .filter(|a| local_udid.as_deref() != Some(a.device_udid.as_str()))
                    .collect();
                Some(ok_response(id, json!({ "apps": ios_apps })))
            }
            Err(err) => Some(domain_error_response(id, -32030, err)),
        },
        "profile.status" => match ql_apple::profile::ProtocolProfile::compiled_default() {
            Ok(p) => Some(ok_response(id, json!(p))),
            Err(err) => Some(domain_error_response(id, -32030, err)),
        },
        "anisette.status" => {
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let status = ql_anisette::AnisetteStatus {
                active_mode: settings.anisette_mode,
                active_provider: "Remote Anisette v3".to_owned(),
                origin: ql_apple::AnisetteOrigin::Mac,
                available: settings.has_remote_consent(),
                remote_consent_accepted: settings.has_remote_consent(),
            };
            Some(ok_response(id, json!(status)))
        }
        "anisette.checkServer" => {
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let servers = settings.anisette_servers(settings.anisette_mode);
            let provider = match ql_anisette::RemoteV3AnisetteProvider::new(
                servers,
                settings.has_remote_consent(),
            ) {
                Ok(provider) => provider,
                Err(error) => return Some(domain_error_response(id, -32040, error)),
            };
            let result = if let Some(url) = req.params.get("url").and_then(Value::as_str) {
                provider
                    .check_server_health(url)
                    .await
                    .map(|info| (url.to_owned(), info))
            } else {
                provider.pick_working_server().await
            };
            match result {
                Ok((url, info)) => Some(ok_response(
                    id,
                    json!({
                        "ok": true, "url": url, "client_info": info,
                    }),
                )),
                Err(error) => Some(domain_error_response(id, -32040, error)),
            }
        }
        "refresh.now" => {
            use ql_device::DeviceService;
            let job_id = match jobs::request_id(&req.params) {
                Ok(id) => id,
                Err(err) => return Some(domain_error_response(id, -32602, err)),
            };
            if matches!(state.store.job_status::<JobStatus>(&job_id), Ok(Some(_))) {
                return Some(ok_response(
                    id,
                    json!({ "due_count": 0, "started": true, "job_id": job_id }),
                ));
            }
            let force = req
                .params
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let settings = match load_settings(&state.store) {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            if !force && !settings.auto_refresh_enabled {
                return Some(ok_response(
                    id,
                    json!({
                        "due_count": 0, "started": false, "waiting_for_device": false, "due_app_ids": [],
                    }),
                ));
            }
            let local_udid = ql_device::local_mac::local_mac_udid();
            let connected_ios = match ql_device::IdeviceService::new().list_devices().await {
                Ok(devices) => devices,
                Err(error) => return Some(domain_error_response(id, -32010, error)),
            };
            let due_res = if force {
                state.store.list_managed_apps().map(|apps| {
                    apps.into_iter()
                        .filter(|a| {
                            a.auto_refresh
                                && a.status != "needs_reauth"
                                && a.status != "fatal_error"
                                && local_udid.as_deref() != Some(a.device_udid.as_str())
                        })
                        .collect::<Vec<_>>()
                })
            } else {
                ql_core::AutoRefreshScheduler::apps_due_for_refresh_with_interval(
                    &state.store,
                    chrono::Utc::now(),
                    settings.refresh_window_hours,
                    settings.refresh_interval_minutes,
                )
            };
            match due_res {
                Ok(all_due) => {
                    let due: Vec<_> = all_due
                        .into_iter()
                        .filter(|a| connected_ios.iter().any(|d| d.udid == a.device_udid))
                        .collect();
                    let due_ids: Vec<String> = due.iter().map(|a| a.id.clone()).collect();
                    let due_count = due_ids.len();
                    if due_count == 0 {
                        return Some(ok_response(
                            id,
                            json!({
                                "due_count": 0,
                                "started": false,
                                "waiting_for_device": connected_ios.is_empty(),
                                "due_app_ids": due_ids,
                            }),
                        ));
                    }

                    let cancel = match state.register_tracked_job(&job_id).await {
                        Ok(Some(cancel)) => cancel,
                        Ok(None) => {
                            return Some(ok_response(
                                id,
                                json!({
                                    "due_count": due_count, "started": true, "job_id": job_id, "due_app_ids": due_ids,
                                }),
                            ));
                        }
                        Err(error) => return Some(domain_error_response(id, -32060, error)),
                    };

                    let job_id_bg = job_id.clone();
                    let state_bg = Arc::clone(&state);
                    let tx_bg = tx.clone();
                    tokio::spawn(async move {
                        let svc = ql_device::IdeviceService::new();
                        let (progress, callback) =
                            JobProgress::new(&job_id_bg, &tx_bg, Some(state_bg.store.clone()));
                        let result = ql_core::refresh_due_apps(
                            &state_bg.store,
                            &settings,
                            &svc,
                            callback,
                            cancel,
                            force,
                        )
                        .await;
                        progress.finish(result.map(|_| ())).await;
                        state_bg.jobs.lock().await.remove(&job_id_bg);
                        state_bg.activity_notify.notify_one();
                    });

                    Some(ok_response(
                        id,
                        json!({
                            "due_count": due_count,
                            "started": true,
                            "job_id": job_id,
                            "due_app_ids": due_ids,
                        }),
                    ))
                }
                Err(err) => Some(domain_error_response(id, -32050, err)),
            }
        }
        #[cfg(any(test, all(debug_assertions, feature = "test-rpc")))]
        "spike.streamDemo" => {
            let steps = req
                .params
                .get("steps")
                .and_then(Value::as_u64)
                .unwrap_or(5)
                .min(100);
            let step_delay_ms = req
                .params
                .get("step_delay_ms")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .min(2_000);

            let job_id = Uuid::new_v4().to_string();
            let cancel = match state.register_job(&job_id).await {
                Ok(cancel) => cancel,
                Err(error) => return Some(domain_error_response(id, -32060, error)),
            };

            let job_id_bg = job_id.clone();
            let state_bg = Arc::clone(&state);
            tokio::spawn(async move {
                for i in 1..=steps {
                    tokio::select! {
                        () = tx.closed() => break,
                        () = cancel.cancelled() => {
                            let notif = RpcNotification {
                                jsonrpc: "2.0",
                                method: "job.progress".to_owned(),
                                params: json!({
                                    "job_id": job_id_bg,
                                    "stage": "cancelled",
                                    "percent": 0,
                                    "message": "job cancelled by client",
                                    "terminal": true,
                                }),
                            };
                            if let Ok(encoded) = serde_json::to_string(&notif) {
                                let _ = tx.send(encoded).await;
                            }
                            break;
                        }
                        () = tokio::time::sleep(Duration::from_millis(step_delay_ms)) => {
                            let percent = (i * 100) / steps.max(1);
                            let terminal = i == steps;
                            let notif = RpcNotification {
                                jsonrpc: "2.0",
                                method: "job.progress".to_owned(),
                                params: json!({
                                    "job_id": job_id_bg,
                                    "stage": if terminal { "completed" } else { "running" },
                                    "percent": percent,
                                    "message": format!("step {i}/{steps}"),
                                    "terminal": terminal,
                                }),
                            };
                            if let Ok(encoded) = serde_json::to_string(&notif)
                                && tx.send(encoded).await.is_err()
                            {
                                break;
                            }
                        }
                    }
                }
                state_bg.jobs.lock().await.remove(&job_id_bg);
                state_bg.activity_notify.notify_one();
                tracing::debug!(job_id = %job_id_bg, "demo stream job finished");
            });

            Some(ok_response(id, json!({ "job_id": job_id })))
        }
        "job.cancel" => {
            let Some(job_id) = req.params.get("job_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required param: job_id",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let found = if let Some(token) = state.jobs.lock().await.get(job_id) {
                token.cancel();
                true
            } else {
                false
            };
            if found {
                Some(ok_response(
                    id,
                    json!({ "cancelled": true, "job_id": job_id }),
                ))
            } else {
                Some(error_response(
                    id,
                    -32004,
                    "job not found",
                    ErrorCode::JobNotFound,
                ))
            }
        }
        other => Some(error_response(
            id,
            -32601,
            &format!("method not found: {other}"),
            ErrorCode::IpcProtocolError,
        )),
    }
}

fn ok_response(id: Value, result: Value) -> RpcResponse {
    RpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(result),
        error: None,
    }
}

/// Shared settings read path. A missing key yields defaults; an incompatible or corrupt
/// record is an error and must never be silently replaced with defaults.
fn load_settings(store: &ql_store::StateStore) -> Result<ql_core::AppSettings, QlError> {
    store
        .get_setting("app_settings")
        .map(|settings| settings.unwrap_or_default())
}

fn error_response(id: Value, rpc_code: i32, message: &str, code: ErrorCode) -> RpcResponse {
    domain_error_response(id, rpc_code, QlError::new(code, message, false))
}

fn domain_error_response(id: Value, rpc_code: i32, error: QlError) -> RpcResponse {
    RpcResponse {
        jsonrpc: "2.0",
        id,
        result: None,
        error: Some(RpcErrorObject {
            code: rpc_code,
            message: error.message.clone(),
            data: Some(error),
        }),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    proptest! {
        #[test]
        fn json_rpc_id_preserves_presence(
            id in proptest::option::of(prop_oneof![
                Just(Value::Null),
                any::<i64>().prop_map(Value::from),
                any::<String>().prop_map(Value::from),
            ]),
        ) {
            let mut message = json!({"jsonrpc": "2.0", "method": "daemon.hello"});
            if let Some(id) = &id {
                message["id"] = id.clone();
            }
            let req: RpcRequest = serde_json::from_value(message).unwrap();
            prop_assert_eq!(req.id, id);
        }

        #[test]
        fn request_size_limit_matches_payload_length(
            offset in -4isize..=4,
            ending in prop_oneof![Just(b"\n".as_slice()), Just(b"\r\n".as_slice()), Just(b"".as_slice())],
            reader_capacity in 1024usize..32000,
        ) {
            let payload_len = MAX_REQUEST_BYTES.checked_add_signed(offset).unwrap();
            let mut wire = vec![b'a'; payload_len];
            wire.extend_from_slice(ending);
            let mut buf = Vec::new();
            let result = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(
                read_request_frame(&mut BufReader::with_capacity(reader_capacity, wire.as_slice()), &mut buf),
            );
            if payload_len <= MAX_REQUEST_BYTES {
                prop_assert_eq!(result.unwrap(), wire.len());
                prop_assert_eq!(buf.as_slice(), &wire[..payload_len]);
            } else {
                prop_assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            }
            prop_assert!(buf.len() <= MAX_REQUEST_BYTES + 2);
        }

        #[test]
        fn job_admission_matches_the_shared_capacity(
            operations in proptest::collection::vec(proptest::option::of(0usize..64), 0..96),
        ) {
            tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
                let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
                let state = ServerState::new("fixture", "test".to_owned(), store);
                let mut expected = std::collections::HashSet::new();
                let mut next_id = 0;
                for operation in operations {
                    if let Some(id) = operation {
                        expected.remove(&id);
                        state.jobs.lock().await.remove(&id.to_string());
                    } else {
                        let result = state.register_job(&next_id.to_string()).await;
                        let admitted = expected.len() < MAX_ACTIVE_JOBS;
                        prop_assert_eq!(result.is_ok(), admitted);
                        if admitted {
                            expected.insert(next_id);
                        } else {
                            prop_assert!(result.unwrap_err().retryable);
                        }
                        next_id += 1;
                    }
                    prop_assert_eq!(state.jobs.lock().await.len(), expected.len());
                }
                Ok(())
            })?;
        }
    }

    #[tokio::test]
    async fn enforces_a_shared_background_job_limit() {
        let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
        let state = ServerState::new("fixture", "test".to_owned(), store);
        for id in 0..MAX_ACTIVE_JOBS {
            state.register_job(&id.to_string()).await.unwrap();
        }
        assert!(
            state
                .register_job("over-budget")
                .await
                .unwrap_err()
                .retryable
        );
        state.jobs.lock().await.remove("0");
        assert!(state.register_job("new").await.is_ok());
    }

    #[tokio::test]
    async fn connection_eof_closes_writer_with_a_quiet_background_task() {
        let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
        let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
        let (client, server) = tokio::io::duplex(8192);
        let (reader, writer) = tokio::io::split(server);
        let connection = tokio::spawn(handle_connection(reader, writer, Arc::clone(&state)));
        let mut client = BufReader::new(client);
        client.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"spike.streamDemo\",\"params\":{\"steps\":100,\"step_delay_ms\":2000}}\n")
            .await.unwrap();
        let mut response = String::new();
        client.read_line(&mut response).await.unwrap();
        assert!(serde_json::from_str::<Value>(&response).unwrap()["result"]["job_id"].is_string());
        drop(client);
        tokio::time::timeout(Duration::from_secs(1), connection)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while !state.jobs.lock().await.is_empty() {
                state.activity_notify.notified().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn settings_get_surfaces_corrupt_config_instead_of_defaults() {
        let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
        store
            .set_setting("app_settings", &serde_json::json!(42))
            .unwrap();
        let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
        let (tx, _rx) = mpsc::channel(1);
        let response = dispatch_request(
            RpcRequest {
                jsonrpc: "2.0".to_owned(),
                id: Some(json!(1)),
                method: "settings.get".to_owned(),
                params: Value::Null,
            },
            state,
            tx,
        )
        .await
        .unwrap();
        let error = response.error.unwrap();
        assert_eq!(error.code, -32030);
        let data = error.data.unwrap();
        assert_eq!(data.code, ErrorCode::ConfigInvalid);
        assert!(data.message.contains("app_settings"));
    }

    #[test]
    fn response_preserves_domain_error_metadata() {
        let error = QlError::new(ErrorCode::AppleGrandSlamUnavailable, "fixture", true)
            .with_raw_code("503");
        let response = domain_error_response(json!(1), -32040, error.clone());
        assert_eq!(response.error.and_then(|rpc| rpc.data), Some(error));
    }

    #[tokio::test]
    async fn terminal_job_progress_waits_for_queue_space() {
        let (tx, mut rx) = mpsc::channel(1);
        let (progress, callback) = JobProgress::new("fixture-job", &tx, None);
        callback(ql_core::StageProgress {
            stage: "installing".to_owned(),
            percent: 70,
            message: "Installing".to_owned(),
            terminal: false,
        });
        callback(ql_core::StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: "Fixture installed".to_owned(),
            terminal: true,
        });
        let completion = tokio::spawn(async move { progress.finish(Ok(())).await });
        tokio::task::yield_now().await;
        assert!(!completion.is_finished());

        let first: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        let second: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(first["params"]["terminal"], false);
        assert_eq!(second["params"]["terminal"], true);
        assert_eq!(second["params"]["job_id"], "fixture-job");
        assert_eq!(second["params"]["message"], "Fixture installed");
        completion.await.unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn unix_socket_permissions_hello_stream_cancel_and_idle_exit() {
        let short_id = &Uuid::new_v4().to_string()[..8];
        let dir = PathBuf::from(format!("/tmp/ql-ipc-{short_id}"));
        let sock = dir.join("d.sock");

        let cfg = ServerConfig {
            transport: TransportMode::UnixSocket(sock.clone()),
            idle_timeout: Duration::from_millis(200),
            daemon_version: "0.1.0-test".to_owned(),
        };

        let store = ql_store::StateStore::open_in_memory().unwrap();
        let server = tokio::spawn(async move { run_server_with_store(cfg, store).await });

        // Wait briefly for socket bind
        for _ in 0..50 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(sock.exists());

        let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let stream = UnixStream::connect(&sock).await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut lines = BufReader::new(r).lines();

        // 1. daemon.hello
        w.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"daemon.hello\",\"params\":{}}\n")
            .await
            .unwrap();
        let resp_line = lines.next_line().await.unwrap().unwrap();
        let resp: Value = serde_json::from_str(&resp_line).unwrap();
        assert_eq!(resp["result"]["protocol"], PROTOCOL_VERSION);
        assert_eq!(resp["result"]["transport"], "unix_socket");

        for (version, id, expected_error) in [
            ("1.0", Value::Null, Some(-32600)),
            ("2.0", Value::Bool(true), Some(-32600)),
            ("2.0", Value::Null, None),
        ] {
            let request = json!({"jsonrpc": version, "id": id, "method": "daemon.hello"});
            w.write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            let line = tokio::time::timeout(Duration::from_secs(1), lines.next_line())
                .await
                .expect("request with an explicit id should receive a response")
                .unwrap()
                .unwrap();
            let response: Value = serde_json::from_str(&line).unwrap();
            assert!(response.get("id").is_some_and(Value::is_null));
            assert_eq!(response["error"]["code"].as_i64(), expected_error);
        }

        // 2. spike.streamDemo + job.cancel
        w.write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"spike.streamDemo\",\"params\":{\"steps\":20,\"step_delay_ms\":50}}\n",
        )
        .await
        .unwrap();
        let start_line = lines.next_line().await.unwrap().unwrap();
        let start_resp: Value = serde_json::from_str(&start_line).unwrap();
        let job_id = start_resp["result"]["job_id"].as_str().unwrap().to_owned();

        let cancel_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "job.cancel",
            "params": { "job_id": job_id }
        });
        w.write_all(format!("{cancel_req}\n").as_bytes())
            .await
            .unwrap();

        let mut saw_cancelled = false;
        for _ in 0..10 {
            let line = lines.next_line().await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("method").and_then(Value::as_str) == Some("job.progress")
                && v["params"]["stage"] == "cancelled"
            {
                saw_cancelled = true;
                break;
            }
        }
        assert!(saw_cancelled);

        // 3. Disconnect and verify server exits cleanly after idle timeout
        drop(w);
        drop(lines);
        let server_res = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server should exit on idle timeout")
            .unwrap();
        assert!(server_res.is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_overlong_socket_path() {
        let long_path = PathBuf::from(format!("/tmp/{}/d.sock", "a".repeat(120)));
        let err = bind_unix_socket(&long_path).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpcSocketPathTooLong);
    }
    #[tokio::test]
    async fn binding_preserves_existing_regular_files_and_live_sockets() {
        let short_id = &Uuid::new_v4().to_string()[..8];
        let dir = PathBuf::from(format!("/tmp/ql-bind-{short_id}"));
        let socket = dir.join("d.sock");
        let listener = bind_unix_socket(&socket).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert!(bind_unix_socket(&socket).is_err());
        assert!(UnixStream::connect(&socket).await.is_ok());

        let unrelated = dir.join("other");
        std::fs::write(&unrelated, b"fixture").unwrap();
        assert!(bind_unix_socket(&unrelated).is_err());
        assert_eq!(std::fs::read(unrelated).unwrap(), b"fixture");
        drop(listener);
        assert!(bind_unix_socket(&socket).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn framer_bounds_input_before_waiting_for_a_newline() {
        let mut buffer = Vec::new();
        let valid = [vec![b'a'; MAX_REQUEST_BYTES], b"\r\n".to_vec()].concat();
        assert_eq!(
            read_request_frame(&mut BufReader::new(valid.as_slice()), &mut buffer)
                .await
                .unwrap(),
            MAX_REQUEST_BYTES + 2
        );
        assert_eq!(buffer.len(), MAX_REQUEST_BYTES);
        let error = read_request_frame(&mut BufReader::new(tokio::io::repeat(b'a')), &mut buffer)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(buffer.len(), MAX_REQUEST_BYTES + 2);
    }

    #[tokio::test]
    async fn launchd_listener_adoption_requires_a_named_unix_stream_socket() {
        let (stream, _peer) = StdUnixStream::pair().unwrap();
        assert!(adopt_launchd_listener(stream.into()).is_err());
        let tcp = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert!(adopt_launchd_listener(tcp.into()).is_err());

        let path = PathBuf::from(format!("/tmp/ql-listener-{}.sock", Uuid::new_v4()));
        let listener = StdUnixListener::bind(&path).unwrap();
        let result = adopt_launchd_listener(listener.into());
        std::fs::remove_file(&path).unwrap();
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn launchd_socket_alias_points_to_the_active_socket_and_is_removed() {
        use std::os::unix::fs::PermissionsExt;

        let base = PathBuf::from("/tmp").join(format!("ql-alias-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let actual = base.join("launchd.sock");
        let listener = StdUnixListener::bind(&actual).unwrap();
        let run_dir = base.join("run");
        let alias = publish_socket_alias_in(&actual, &run_dir).unwrap();
        assert_eq!(std::fs::read_link(&alias).unwrap(), actual);
        assert_eq!(
            std::fs::metadata(&run_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        std::fs::remove_file(&alias).unwrap();
        std::fs::write(&alias, b"not a socket").unwrap();
        assert!(publish_socket_alias_in(&actual, &run_dir).is_none());
        std::fs::remove_file(&alias).unwrap();

        let alias = publish_socket_alias_in(&actual, &run_dir).unwrap();
        remove_socket_alias(&alias);
        assert!(!alias.exists());
        assert!(actual.exists());
        drop(listener);
        std::fs::remove_file(&actual).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
