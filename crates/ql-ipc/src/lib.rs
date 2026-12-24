//! JSON-RPC 2.0 NDJSON IPC server supporting Unix domain sockets (`0600` + `LOCAL_PEERCRED`),
//! `launchd` socket activation (`launch_activate_socket`), and `--stdio` fallback.

mod jobs;
mod refresh;
mod socket;
pub use socket::bind_unix_socket;
use socket::{activate_launchd_socket, publish_socket_alias, remove_socket_alias, verify_peer_uid};
#[cfg(test)]
use socket::{adopt_launchd_listener, publish_socket_alias_in};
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
use tokio::sync::{Notify, Semaphore, broadcast, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;
use zeroize::Zeroize;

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

async fn run_blocking<T, F>(f: F) -> Result<T, QlError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, QlError> + Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("blocking task failed: {e}"),
            false,
        )
    })?
}

async fn load_settings_async(
    store: &Arc<ql_store::StateStore>,
) -> Result<ql_core::AppSettings, QlError> {
    let store = Arc::clone(store);
    run_blocking(move || load_settings(&store)).await
}

const MAX_SYSLOG_STREAMS: usize = 8;

struct ServerState {
    transport_label: &'static str,
    daemon_version: String,
    active_clients: AtomicUsize,
    jobs: std::sync::Mutex<HashMap<String, CancellationToken>>,
    syslog_streams: std::sync::Mutex<HashMap<String, CancellationToken>>,
    device_hub: Arc<DeviceHub>,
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
            jobs: std::sync::Mutex::new(HashMap::new()),
            syslog_streams: std::sync::Mutex::new(HashMap::new()),
            device_hub: Arc::new(DeviceHub::new()),
            pending_2fa: two_factor::Challenges::default(),
            store,
            activity_notify: Notify::new(),
        }
    }

    fn lock_jobs(&self) -> std::sync::MutexGuard<'_, HashMap<String, CancellationToken>> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_syslog(&self) -> std::sync::MutexGuard<'_, HashMap<String, CancellationToken>> {
        self.syslog_streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(any(test, all(debug_assertions, feature = "test-rpc")))]
    fn register_job(&self, id: &str) -> Result<CancellationToken, QlError> {
        let mut jobs = self.lock_jobs();
        check_job_capacity(jobs.len())?;
        let token = CancellationToken::new();
        jobs.insert(id.to_owned(), token.clone());
        self.activity_notify.notify_one();
        Ok(token)
    }

    fn register_syslog(&self, id: &str) -> Result<CancellationToken, QlError> {
        let mut streams = self.lock_syslog();
        if streams.len() >= MAX_SYSLOG_STREAMS {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                "The daemon is already running too many syslog streams",
                true,
            ));
        }
        let token = CancellationToken::new();
        streams.insert(id.to_owned(), token.clone());
        self.activity_notify.notify_one();
        Ok(token)
    }

    async fn register_tracked_job(&self, id: &str) -> Result<Option<CancellationToken>, QlError> {
        let store = Arc::clone(&self.store);
        let id_owned = id.to_owned();
        if run_blocking(move || store.job_status::<JobStatus>(&id_owned))
            .await?
            .is_some()
        {
            return Ok(None);
        }
        {
            let jobs = self.lock_jobs();
            if jobs.contains_key(id) {
                return Ok(None);
            }
            check_job_capacity(jobs.len())?;
        }
        let store = Arc::clone(&self.store);
        let id_owned = id.to_owned();
        let reserved =
            run_blocking(move || store.reserve_job_status(&id_owned, &JobStatus::queued())).await?;
        if !reserved {
            return Ok(None);
        }
        let mut jobs = self.lock_jobs();
        if jobs.contains_key(id) {
            return Ok(None);
        }
        check_job_capacity(jobs.len())?;
        let token = CancellationToken::new();
        jobs.insert(id.to_owned(), token.clone());
        self.activity_notify.notify_one();
        Ok(Some(token))
    }

    fn cancel_all_background(&self) {
        for job in self.lock_jobs().values() {
            job.cancel();
        }
        for stream in self.lock_syslog().values() {
            stream.cancel();
        }
        self.device_hub.shutdown();
    }

    fn background_empty(&self) -> bool {
        self.lock_jobs().is_empty() && self.lock_syslog().is_empty()
    }

    /// Cancels every job and stream and waits for them to stop. An installation
    /// records its outcome while it stops: exiting earlier leaves the app marked as
    /// unconfirmed, which pauses its Auto-Refresh.
    async fn stop_background(&self) {
        let stopped = tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
            loop {
                // A connection that is still open can start another job meanwhile.
                self.cancel_all_background();
                if self.background_empty() {
                    break;
                }
                self.activity_notify.notified().await;
            }
        });
        if stopped.await.is_err() {
            warn!("background cleanup exceeded the shutdown deadline");
        }
    }

    async fn is_idle(&self) -> bool {
        self.active_clients.load(Ordering::SeqCst) == 0
            && self.background_empty()
            && self.pending_2fa.is_empty().await
    }
}

struct ClientSlotGuard(Arc<ServerState>);

impl ClientSlotGuard {
    fn acquire(state: Arc<ServerState>) -> Self {
        state.active_clients.fetch_add(1, Ordering::SeqCst);
        state.activity_notify.notify_one();
        Self(state)
    }
}

impl Drop for ClientSlotGuard {
    fn drop(&mut self) {
        self.0.active_clients.fetch_sub(1, Ordering::SeqCst);
        self.0.activity_notify.notify_one();
    }
}

struct JobSlotGuard {
    state: Arc<ServerState>,
    id: String,
}

impl JobSlotGuard {
    fn new(state: Arc<ServerState>, id: String) -> Self {
        Self { state, id }
    }
}

impl Drop for JobSlotGuard {
    fn drop(&mut self) {
        self.state.lock_jobs().remove(&self.id);
        self.state.activity_notify.notify_one();
    }
}

struct SyslogSlotGuard {
    state: Arc<ServerState>,
    id: String,
}

impl SyslogSlotGuard {
    fn new(state: Arc<ServerState>, id: String) -> Self {
        Self { state, id }
    }
}

impl Drop for SyslogSlotGuard {
    fn drop(&mut self) {
        self.state.lock_syslog().remove(&self.id);
        self.state.activity_notify.notify_one();
    }
}

/// Runs the IPC server according to `config`.
pub async fn run_server(config: ServerConfig) -> Result<(), QlError> {
    run_server_with_shutdown(config, CancellationToken::new()).await
}

/// Runs the IPC server with an external shutdown cancellation token.
pub async fn run_server_with_shutdown(
    config: ServerConfig,
    shutdown: CancellationToken,
) -> Result<(), QlError> {
    let store = ql_store::StateStore::open_default()?;
    ql_core::sweep_managed_inputs(&store);
    run_server_with_store(config, store, shutdown).await
}

async fn run_server_with_store(
    config: ServerConfig,
    store: ql_store::StateStore,
    shutdown: CancellationToken,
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
            tokio::select! {
                () = handle_connection(stdin, stdout, Arc::clone(&state)) => {}
                () = shutdown.cancelled() => {
                    info!("received shutdown signal on stdio transport; stopping active jobs");
                }
            }
            state.stop_background().await;
            Ok(())
        }
        TransportMode::UnixSocket(path) => {
            let listener = bind_unix_socket(&path)?;
            info!(
                transport = "unix_socket",
                idle_timeout_secs = config.idle_timeout.as_secs(),
                "starting quantloadlyd IPC server"
            );
            let socket = std::fs::symlink_metadata(&path).map_err(socket::socket_error)?;
            let res = serve_unix_listener(&listener, state, config.idle_timeout, shutdown).await;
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
            let result = serve_unix_listener(&listener, state, config.idle_timeout, shutdown).await;
            if let Some((alias, target)) = alias {
                remove_socket_alias(&alias, &target);
            }
            result
        }
    }
}

async fn serve_unix_listener(
    listener: &UnixListener,
    state: Arc<ServerState>,
    idle_timeout: Duration,
    shutdown: CancellationToken,
) -> Result<(), QlError> {
    loop {
        let idle_sleep = tokio::time::sleep(idle_timeout);
        tokio::pin!(idle_sleep);

        tokio::select! {
            () = shutdown.cancelled() => {
                info!("received shutdown signal; stopping IPC listener");
                state.stop_background().await;
                return Ok(());
            }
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
                        tokio::spawn(async move {
                            let _slot = ClientSlotGuard::acquire(Arc::clone(&st));
                            let (reader, writer) = stream.into_split();
                            handle_connection(reader, writer, st).await;
                        });
                    }
                    Err(e) => {
                        warn!(error = %e, "IPC accept error");
                        tokio::time::sleep(Duration::from_millis(50)).await;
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
/// launchd has to wait longer than this before it kills the daemon: see `ExitTimeOut`
/// in the launch agent plist and in `LaunchAgentManager.swift`.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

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

const MAX_CONCURRENT_RPCS_PER_CONN: usize = 16;

struct DeviceHub {
    tx: broadcast::Sender<()>,
    state: std::sync::Mutex<DeviceHubState>,
}

struct DeviceHubState {
    subscribers: usize,
    watcher_cancel: Option<CancellationToken>,
    shutdown: bool,
}

impl DeviceHub {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            tx,
            state: std::sync::Mutex::new(DeviceHubState {
                subscribers: 0,
                watcher_cancel: None,
                shutdown: false,
            }),
        }
    }

    fn subscribe(self: &Arc<Self>, client_tx: mpsc::Sender<String>) -> DeviceWatch {
        let mut hub_rx = self.tx.subscribe();
        let start_cancel = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.subscribers += 1;
            if guard.watcher_cancel.is_none() && !guard.shutdown {
                let cancel = CancellationToken::new();
                guard.watcher_cancel = Some(cancel.clone());
                Some(cancel)
            } else {
                None
            }
        };

        if let Some(cancel) = start_cancel {
            let hub_tx = self.tx.clone();
            // usbmuxd's listen stream is !Send. Construct and poll it on one worker.
            tokio::task::spawn_blocking(move || {
                tokio::runtime::Handle::current().block_on(async move {
                    tokio::select! {
                        () = cancel.cancelled() => {},
                        () = Self::listen(hub_tx, cancel.clone()) => {}
                    }
                });
            });
        }

        let relay_task = tokio::spawn(async move {
            while let Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) = hub_rx.recv().await {
                let encoded =
                    json!({"jsonrpc":"2.0","method":"devices.changed","params":{}}).to_string();
                if client_tx.send(encoded).await.is_err() {
                    break;
                }
            }
        });

        DeviceWatch {
            hub: Arc::clone(self),
            relay_task,
        }
    }

    fn unsubscribe(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.subscribers = guard.subscribers.saturating_sub(1);
        if guard.subscribers == 0
            && let Some(cancel) = guard.watcher_cancel.take()
        {
            cancel.cancel();
        }
    }

    fn shutdown(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.shutdown = true;
        if let Some(cancel) = guard.watcher_cancel.take() {
            cancel.cancel();
        }
    }

    async fn listen(tx: broadcast::Sender<()>, cancel: CancellationToken) {
        let service = ql_device::IdeviceService::new();
        loop {
            if cancel.is_cancelled() {
                return;
            }
            let (events, mut rx) = mpsc::channel(16);
            let watch = service.watch_devices(events, cancel.clone());
            tokio::pin!(watch);
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    _ = &mut watch => break,
                    event = rx.recv() => {
                        if event.is_none() {
                            break;
                        }
                        ql_device::invalidate_cache();
                        let _ = tx.send(());
                    }
                }
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    }
}

/// Connection-scoped subscription backed by the daemon's shared `DeviceHub`.
struct DeviceWatch {
    hub: Arc<DeviceHub>,
    relay_task: tokio::task::JoinHandle<()>,
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        self.relay_task.abort();
        self.hub.unsubscribe();
    }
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
            let Some(mut line) = line else { break };
            line.push('\n');
            let write = async {
                writer.write_all(line.as_bytes()).await?;
                writer.flush().await
            };
            if !matches!(tokio::time::timeout(WRITE_TIMEOUT, write).await, Ok(Ok(()))) {
                break;
            }
        }
    });

    let rpc_semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_RPCS_PER_CONN));
    let mut in_flight: JoinSet<()> = JoinSet::new();
    let mut watcher: Option<DeviceWatch> = None;
    let mut reader = BufReader::new(reader);
    let mut frame = Vec::new();
    loop {
        while in_flight.try_join_next().is_some() {}
        let read = tokio::select! {
            read = read_request_frame(&mut reader, &mut frame) => read,
            _ = &mut writer_task => {
                in_flight.abort_all();
                return;
            }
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
        let parsed = serde_json::from_slice::<RpcRequest>(&frame);
        frame.zeroize();
        let req: RpcRequest = match parsed {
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

        if req.jsonrpc == "2.0"
            && req.method == "devices.watch"
            && req
                .id
                .as_ref()
                .is_some_and(|id| id.is_number() || id.is_string() || id.is_null())
        {
            let req_id = req.id.unwrap_or(Value::Null);
            let resp = match req.params.get("enabled").and_then(Value::as_bool) {
                Some(enabled) => {
                    watcher.take();
                    if enabled {
                        watcher = Some(state.device_hub.subscribe(tx.clone()));
                    }
                    ok_response(req_id, json!({"watching": watcher.is_some()}))
                }
                None => error_response(
                    req_id,
                    -32602,
                    "missing or invalid boolean param: enabled",
                    ErrorCode::IpcProtocolError,
                ),
            };
            if let Ok(encoded) = serde_json::to_string(&resp)
                && tx.send(encoded).await.is_err()
            {
                break;
            }
        } else {
            let permit = tokio::select! {
                permit = Arc::clone(&rpc_semaphore).acquire_owned() => match permit {
                    Ok(permit) => permit,
                    Err(_) => break,
                },
                _ = &mut writer_task => {
                    in_flight.abort_all();
                    return;
                }
            };
            let req_state = Arc::clone(&state);
            let req_tx = tx.clone();
            in_flight.spawn(async move {
                let _permit = permit;
                if let Some(resp) = dispatch_request(req, req_state, req_tx.clone()).await
                    && let Ok(encoded) = serde_json::to_string(&resp)
                {
                    let _ = req_tx.send(encoded).await;
                }
            });
        }
    }

    frame.zeroize();

    while !in_flight.is_empty() {
        tokio::select! {
            res = in_flight.join_next() => {
                if res.is_none() {
                    break;
                }
            }
            _ = &mut writer_task => {
                in_flight.abort_all();
                return;
            }
        }
    }

    drop(watcher);
    input_closed.cancel();
    drop(tx);
    let _ = writer_task.await;
}

mod dispatch;
use dispatch::dispatch_request;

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
mod tests;
