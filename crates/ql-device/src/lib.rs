//! iOS/iPadOS device transport layer built on `idevice` (`/var/run/usbmuxd`) + Apple Silicon Mac wrapper.

pub mod local_mac;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use idevice::IdeviceService as IdeService;
use idevice::afc::{AfcClient, file::FileDescriptor, opcode::AfcFopenMode};
use idevice::house_arrest::HouseArrestClient;
use idevice::installation_proxy::InstallationProxyClient;
use idevice::lockdown::LockdownClient;
use idevice::misagent::MisagentClient;
use idevice::syslog_relay::SyslogRelayClient;
use idevice::usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection, UsbmuxdListenEvent};
use ql_types::{ErrorCode, QlError};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

const LABEL: &str = "quantloadly";
const AFC_OP_TIMEOUT: Duration = Duration::from_secs(30);
/// Limit for a single request outside an installation. It must stay below the
/// app's 45-second IPC deadline, so that a silent device ends in a device error.
const DEVICE_QUERY_TIMEOUT: Duration = Duration::from_secs(30);
const INSTALL_PROXY_TIMEOUT: Duration = Duration::from_secs(600);
/// Short shared cache for device enumeration. `list_devices` opens usbmuxd and a
/// Lockdown session per device, and status refreshes arrive in bursts.
const DEVICE_CACHE_TTL: Duration = Duration::from_secs(1);

type DeviceCache = Mutex<Option<(Instant, Arc<Vec<DeviceSummary>>)>>;
static DEVICE_CACHE: OnceLock<DeviceCache> = OnceLock::new();

pub fn invalidate_cache() {
    if let Some(cache) = DEVICE_CACHE.get()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = None;
    }
}

fn cached_devices() -> Option<Arc<Vec<DeviceSummary>>> {
    let cache = DEVICE_CACHE.get_or_init(|| Mutex::new(None));
    let guard = cache.lock().ok()?;
    let (timestamp, devices) = guard.as_ref()?;
    (timestamp.elapsed() < DEVICE_CACHE_TTL).then(|| Arc::clone(devices))
}

fn cache_devices(devices: &[DeviceSummary]) {
    let cache = DEVICE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), Arc::new(devices.to_vec())));
    }
}

fn afc_write_timeout(byte_len: usize) -> Duration {
    let mb = (byte_len / (1024 * 1024)) as u64;
    Duration::from_secs(60 + mb.saturating_mul(10))
}

async fn with_cancel_timeout<T, F>(
    cancel: &CancellationToken,
    timeout: Duration,
    timeout_msg: &str,
    fut: F,
) -> Result<T, QlError>
where
    F: std::future::Future<Output = Result<T, QlError>>,
{
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(QlError::new(
            ErrorCode::JobCancelled,
            "operation cancelled by user",
            false,
        )),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(QlError::new(
                ErrorCode::DeviceWifiAsleep,
                timeout_msg.to_owned(),
                true,
            )),
        },
    }
}

async fn device_query<T>(
    timeout: Duration,
    query: impl std::future::Future<Output = Result<T, QlError>>,
) -> Result<T, QlError> {
    with_cancel_timeout(
        &CancellationToken::new(),
        timeout,
        "The device did not answer. Unlock it or reconnect it via USB, then retry.",
        query,
    )
    .await
}

/// Chunk message sent into [`DeviceService::install_streaming_ipa`].
///
/// An explicit [`UploadChunk::Finish`] sentinel is required before `installation_proxy`
/// is invoked, guaranteeing that a dropped/errored producer can never trigger installation
/// of a truncated `.ipa`.
#[derive(Debug)]
pub enum UploadChunk {
    Data(Vec<u8>),
    Finish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    Usb,
    Wifi,
    LocalMac,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub udid: String,
    pub name: String,
    pub product_type: Option<String>,
    pub ios_version: Option<String>,
    pub architecture: Option<String>,
    pub connection: ConnectionKind,
    pub paired: bool,
    pub developer_mode_enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallProgress {
    pub stage: String,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DeviceEvent {
    Connected {
        udid: String,
        device_id: u32,
        connection: ConnectionKind,
    },
    Disconnected {
        device_id: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAppInfo {
    pub bundle_id: String,
    pub name: String,
    pub version: Option<String>,
}

pub type ProgressCallback = Arc<dyn Fn(InstallProgress) + Send + Sync>;

#[async_trait]
pub trait DeviceService: Send + Sync {
    async fn list_devices(&self) -> Result<Vec<DeviceSummary>, QlError>;

    /// Recheck the exact target for each refresh, independently of batch discovery.
    async fn prepare_refresh(
        &self,
        udid: &str,
        _cancel: &CancellationToken,
    ) -> Result<(), QlError> {
        if self
            .list_devices()
            .await?
            .iter()
            .any(|device| device.udid == udid)
        {
            Ok(())
        } else {
            Err(QlError::new(
                ErrorCode::DeviceTransportError,
                "Device disconnected before refresh",
                true,
            ))
        }
    }

    async fn install_signed_ipa(
        &self,
        udid: &str,
        ipa_path: &Path,
        chunk_mb: usize,
        progress: ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError>;

    async fn list_installed_apps(&self, udid: &str) -> Result<Vec<InstalledAppInfo>, QlError>;

    async fn export_pairing_file(&self, udid: &str) -> Result<Vec<u8>, QlError>;

    async fn inject_pairing_file(
        &self,
        udid: &str,
        bundle_id: &str,
        remote_path: &str,
        data: &[u8],
    ) -> Result<(), QlError>;

    /// Whether this device service supports concurrent streaming `.ipa` upload over a single AFC file.
    fn supports_streaming_ipa(&self) -> bool {
        false
    }

    /// Streams a `.ipa` archive directly from an async chunk channel into a single AFC file
    /// in `PublicStaging/`, then installs it via `installation_proxy` and cleans up afterwards.
    #[allow(clippy::too_many_arguments)]
    async fn install_streaming_ipa(
        &self,
        _udid: &str,
        _remote_file_name: &str,
        _estimated_total_bytes: u64,
        _chunks_rx: mpsc::Receiver<UploadChunk>,
        _progress: ProgressCallback,
        _cancel: CancellationToken,
    ) -> Result<(), QlError> {
        Err(QlError::new(
            ErrorCode::DeviceTransportError,
            "streaming IPA upload unsupported by this device service",
            false,
        ))
    }
}

/// Live `idevice` implementation talking to `/var/run/usbmuxd`.
#[derive(Debug, Default, Clone)]
pub struct IdeviceService;

impl IdeviceService {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Starts an event-driven `usbmuxd` listen stream (zero polling).
    pub async fn watch_devices(
        &self,
        tx: mpsc::Sender<DeviceEvent>,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        let mut conn = connect_usbmuxd().await?;
        let mut stream = conn.listen().await.map_err(map_idevice_error)?;

        loop {
            tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                item = stream.next() => {
                    match item {
                        Some(Ok(UsbmuxdListenEvent::Connected(dev))) => {
                            invalidate_cache();
                            let connection = match dev.connection_type {
                                Connection::Usb => ConnectionKind::Usb,
                                Connection::Network(_) => ConnectionKind::Wifi,
                                Connection::Unknown(_) => ConnectionKind::Usb,
                            };
                            let ev = DeviceEvent::Connected {
                                udid: dev.udid,
                                device_id: dev.device_id,
                                connection,
                            };
                            if tx.send(ev).await.is_err() {
                                return Ok(());
                            }
                        }
                        Some(Ok(UsbmuxdListenEvent::Disconnected(device_id))) => {
                            invalidate_cache();
                            if tx.send(DeviceEvent::Disconnected { device_id }).await.is_err() {
                                return Ok(());
                            }
                        }
                        Some(Err(e)) => return Err(map_idevice_error(e)),
                        None => return Ok(()),
                    }
                }
            }
        }
    }

    /// Streams device syslog lines via `syslog_relay` until cancelled.
    pub async fn stream_syslog(
        &self,
        udid: &str,
        tx: mpsc::Sender<String>,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        let provider = resolve_provider(udid).await?;
        let mut relay = SyslogRelayClient::connect(&provider)
            .await
            .map_err(map_idevice_error)?;

        loop {
            tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                line = relay.next() => {
                    match line {
                        Ok(msg) => {
                            if tx.send(msg).await.is_err() {
                                return Ok(());
                            }
                        }
                        Err(e) => return Err(map_idevice_error(e)),
                    }
                }
            }
        }
    }

    /// Lists raw provisioning profiles installed on the device via `misagent`.
    pub async fn list_provisioning_profiles(&self, udid: &str) -> Result<Vec<Vec<u8>>, QlError> {
        let provider = resolve_provider(udid).await?;
        let mut mis = MisagentClient::connect(&provider)
            .await
            .map_err(map_idevice_error)?;
        mis.copy_all().await.map_err(map_idevice_error)
    }
}

#[async_trait]
impl DeviceService for IdeviceService {
    async fn list_devices(&self) -> Result<Vec<DeviceSummary>, QlError> {
        if let Some(cached) = cached_devices() {
            return Ok((*cached).clone());
        }
        let (raw_devices, pair_records) = device_query(DEVICE_QUERY_TIMEOUT, async {
            let mut conn = connect_usbmuxd().await?;
            let raw_devices = conn.get_devices().await.map_err(map_idevice_error)?;
            let mut pair_records = HashMap::with_capacity(raw_devices.len());
            for dev in &raw_devices {
                if !pair_records.contains_key(&dev.udid) {
                    pair_records
                        .insert(dev.udid.clone(), conn.get_pair_record(&dev.udid).await.ok());
                }
            }
            Ok((raw_devices, pair_records))
        })
        .await?;

        let addr = UsbmuxdAddr::from_env_var().unwrap_or_default();
        let queries = raw_devices.into_iter().map(|dev| {
            let pair = pair_records.get(&dev.udid).and_then(Clone::clone);
            let provider = dev.to_provider(addr.clone(), LABEL);
            let connection = match dev.connection_type {
                Connection::Usb => ConnectionKind::Usb,
                Connection::Network(_) => ConnectionKind::Wifi,
                Connection::Unknown(_) => ConnectionKind::Usb,
            };
            async move {
                let mut summary = DeviceSummary {
                    udid: dev.udid,
                    name: "iOS Device".to_owned(),
                    product_type: None,
                    ios_version: None,
                    architecture: None,
                    connection,
                    paired: false,
                    developer_mode_enabled: None,
                };
                let _ = tokio::time::timeout(Duration::from_secs(4), async {
                    if let Ok(mut lockdown) = LockdownClient::connect(&provider).await {
                        if let Ok(val) = lockdown.get_value(Some("DeviceName"), None).await
                            && let Some(s) = val.as_string()
                        {
                            summary.name = s.to_owned();
                        }
                        if let Ok(val) = lockdown.get_value(Some("ProductType"), None).await
                            && let Some(s) = val.as_string()
                        {
                            summary.product_type = Some(s.to_owned());
                        }
                        if let Ok(val) = lockdown.get_value(Some("ProductVersion"), None).await
                            && let Some(s) = val.as_string()
                        {
                            summary.ios_version = Some(s.to_owned());
                        }
                        if let Ok(val) = lockdown.get_value(Some("CPUArchitecture"), None).await
                            && let Some(s) = val.as_string()
                        {
                            summary.architecture = Some(s.to_owned());
                        }
                        if let Some(pair) = pair
                            && lockdown.start_session(&pair).await.is_ok()
                        {
                            summary.paired = true;
                            if let Ok(val) = lockdown
                                .get_value(
                                    Some("DeveloperModeStatus"),
                                    Some("com.apple.security.mac.amfi"),
                                )
                                .await
                            {
                                summary.developer_mode_enabled = val.as_boolean();
                            }
                        }
                    }
                })
                .await;
                summary
            }
        });
        let out = futures::future::join_all(queries).await;

        let out = dedupe_devices(out);
        cache_devices(&out);
        Ok(out)
    }

    async fn prepare_refresh(&self, udid: &str, cancel: &CancellationToken) -> Result<(), QlError> {
        // Probe the actual transfer service without touching PublicStaging.
        open_transport(udid, cancel, None).await.map(|_| ())
    }

    async fn install_signed_ipa(
        &self,
        udid: &str,
        ipa_path: &Path,
        chunk_mb: usize,
        progress: ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        let (provider, mut afc) = open_transport(udid, &cancel, Some(&progress)).await?;
        let chunk_size = chunk_mb.clamp(1, 16) * 1024 * 1024;

        let metadata = tokio::fs::metadata(ipa_path).await.map_err(|e| {
            QlError::new(
                ErrorCode::IpaCorruptArchive,
                format!("cannot read IPA {}: {e}", ipa_path.display()),
                false,
            )
        })?;
        let total_bytes = metadata.len().max(1);
        let file_name = ipa_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("app.ipa");
        let remote_path = format!("PublicStaging/ql-signed-{}.ipa", uuid::Uuid::new_v4());

        prepare_staging(&mut afc, &cancel).await;

        progress(InstallProgress {
            stage: "uploading".to_owned(),
            percent: 0,
            message: format!("Uploading {file_name}"),
        });

        let mut local_file = tokio::fs::File::open(ipa_path).await.map_err(|e| {
            QlError::new(
                ErrorCode::IpaCorruptArchive,
                format!("failed to open IPA: {e}"),
                false,
            )
        })?;
        let mut remote_file = open_staged_ipa(&mut afc, &remote_path, &cancel).await?;

        let mut buf = vec![0u8; chunk_size];
        let mut sent: u64 = 0;
        let mut last_reported_pct: Option<u8> = None;

        let upload = async {
            loop {
                if cancel.is_cancelled() {
                    return Err(QlError::new(
                        ErrorCode::JobCancelled,
                        "upload cancelled by user",
                        false,
                    ));
                }
                let n = local_file.read(&mut buf).await.map_err(|error| {
                    QlError::new(
                        ErrorCode::IpaCorruptArchive,
                        format!("failed reading IPA chunk: {error}"),
                        false,
                    )
                })?;
                if n == 0 {
                    break;
                }
                with_cancel_timeout(
                    &cancel,
                    afc_write_timeout(n),
                    "AFC upload timed out — check Wi-Fi connection or connect via USB",
                    async {
                        remote_file
                            .write_entire(&buf[..n])
                            .await
                            .map_err(map_idevice_error)
                    },
                )
                .await?;
                sent = sent.saturating_add(n as u64);
                let pct = ((sent.saturating_mul(100)) / total_bytes).min(100) as u8;
                let should_emit = match last_reported_pct {
                    None => true,
                    Some(prev) => pct == 100 || pct >= prev.saturating_add(5),
                };
                if should_emit {
                    last_reported_pct = Some(pct);
                    progress(InstallProgress {
                        stage: "uploading".to_owned(),
                        percent: pct,
                        message: format!(
                            "Uploaded {pct}% ({:.1} MB)",
                            sent as f64 / (1024.0 * 1024.0)
                        ),
                    });
                }
            }
            Ok(())
        }
        .await;
        if let Err(error) = finish_staged_upload(remote_file, upload, &cancel).await {
            remove_staged_ipa(&mut afc, &remote_path).await;
            return Err(error);
        }

        if cancel.is_cancelled() {
            remove_staged_ipa(&mut afc, &remote_path).await;
            return Err(QlError::new(
                ErrorCode::JobCancelled,
                "install cancelled before installation_proxy",
                false,
            ));
        }

        install_staged_ipa(&mut afc, &provider, &remote_path, progress, &cancel).await?;

        debug!(udid = %ql_types::redact_identifier(udid), "IPA installed successfully");
        Ok(())
    }

    fn supports_streaming_ipa(&self) -> bool {
        true
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_streaming_ipa(
        &self,
        udid: &str,
        remote_file_name: &str,
        estimated_total_bytes: u64,
        mut chunks_rx: mpsc::Receiver<UploadChunk>,
        progress: ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        validate_remote_staging_name(remote_file_name)?;
        let (provider, mut afc) = open_transport(udid, &cancel, Some(&progress)).await?;

        prepare_staging(&mut afc, &cancel).await;

        let remote_path = format!("PublicStaging/{remote_file_name}");
        let mut remote_file = open_staged_ipa(&mut afc, &remote_path, &cancel).await?;

        let denom = estimated_total_bytes.max(1);
        let mut sent: u64 = 0;
        let mut last_reported_pct: Option<u8> = None;
        let upload = async {
            loop {
                let next_msg = tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        return Err(QlError::new(
                            ErrorCode::JobCancelled,
                            "dynamic upload cancelled by user",
                            false,
                        ));
                    }
                    msg = chunks_rx.recv() => msg,
                };

                match next_msg {
                    Some(UploadChunk::Data(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        with_cancel_timeout(
                            &cancel,
                            afc_write_timeout(chunk.len()),
                            "AFC upload timed out — check Wi-Fi connection or connect via USB",
                            async {
                                remote_file
                                    .write_entire(&chunk)
                                    .await
                                    .map_err(map_idevice_error)
                            },
                        )
                        .await?;
                        sent = sent.saturating_add(chunk.len() as u64);
                        let pct = ((sent.saturating_mul(100)) / denom).min(99) as u8;
                        let should_emit = match last_reported_pct {
                            None => true,
                            Some(prev) => pct >= prev.saturating_add(5),
                        };
                        if should_emit {
                            last_reported_pct = Some(pct);
                            progress(InstallProgress {
                                stage: "uploading".to_owned(),
                                percent: pct,
                                message: format!(
                                    "Uploaded {pct}% ({:.1} MB)",
                                    sent as f64 / (1024.0 * 1024.0)
                                ),
                            });
                        }
                    }
                    Some(UploadChunk::Finish) => break Ok(()),
                    None => {
                        break Err(QlError::new(
                            ErrorCode::JobCancelled,
                            "upload stream aborted before completion",
                            false,
                        ));
                    }
                }
            }
        }
        .await;
        if let Err(error) = finish_staged_upload(remote_file, upload, &cancel).await {
            remove_staged_ipa(&mut afc, &remote_path).await;
            return Err(error);
        }

        progress(InstallProgress {
            stage: "uploading".to_owned(),
            percent: 100,
            message: format!(
                "Upload complete ({:.1} MB)",
                sent as f64 / (1024.0 * 1024.0)
            ),
        });

        install_staged_ipa(&mut afc, &provider, &remote_path, progress, &cancel).await?;

        debug!(udid = %ql_types::redact_identifier(udid), "Streaming IPA installed successfully");
        Ok(())
    }

    async fn list_installed_apps(&self, udid: &str) -> Result<Vec<InstalledAppInfo>, QlError> {
        let apps = device_query(DEVICE_QUERY_TIMEOUT, async {
            let provider = resolve_provider(udid).await?;
            let mut inst = InstallationProxyClient::connect(&provider)
                .await
                .map_err(map_idevice_error)?;
            inst.get_apps(Some("User"), None)
                .await
                .map_err(map_idevice_error)
        })
        .await?;
        let mut result = Vec::with_capacity(apps.len());
        for (bundle_id, val) in apps {
            let dict = val.as_dictionary();
            let name = dict
                .and_then(|d| {
                    d.get("CFBundleDisplayName")
                        .or_else(|| d.get("CFBundleName"))
                })
                .and_then(plist::Value::as_string)
                .unwrap_or(&bundle_id)
                .to_owned();
            let version = dict
                .and_then(|d| d.get("CFBundleShortVersionString"))
                .and_then(plist::Value::as_string)
                .map(str::to_owned);
            result.push(InstalledAppInfo {
                bundle_id,
                name,
                version,
            });
        }
        Ok(result)
    }

    async fn export_pairing_file(&self, udid: &str) -> Result<Vec<u8>, QlError> {
        device_query(DEVICE_QUERY_TIMEOUT, async {
            let mut conn = connect_usbmuxd().await?;
            let pair = conn
                .get_pair_record(udid)
                .await
                .map_err(map_idevice_error)?;
            pair.serialize().map_err(map_idevice_error)
        })
        .await
    }

    async fn inject_pairing_file(
        &self,
        udid: &str,
        bundle_id: &str,
        remote_path: &str,
        data: &[u8],
    ) -> Result<(), QlError> {
        validate_pairing_destination(remote_path)?;
        device_query(DEVICE_QUERY_TIMEOUT, async {
            let provider = resolve_provider(udid).await?;
            let house_arrest = HouseArrestClient::connect(&provider)
                .await
                .map_err(map_idevice_error)?;
            let mut afc = house_arrest
                .vend_documents(bundle_id.to_owned())
                .await
                .map_err(map_idevice_error)?;
            let mut file = afc
                .open(remote_path, AfcFopenMode::WrOnly)
                .await
                .map_err(map_idevice_error)?;
            file.write_entire(data).await.map_err(map_idevice_error)?;
            file.close().await.map_err(map_idevice_error)
        })
        .await
    }
}

fn validate_pairing_destination(path: &str) -> Result<(), QlError> {
    if path.contains('\\')
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(QlError::new(
            ErrorCode::IpaPathTraversalBlocked,
            "Pairing destination must be a relative file path in the app's Documents directory",
            false,
        ));
    }
    Ok(())
}

/// One row per physical device. When usbmuxd exposes the same UDID over USB and
/// Wi-Fi, the USB route wins, matching `resolve_provider` and the install path.
fn dedupe_devices(devices: Vec<DeviceSummary>) -> Vec<DeviceSummary> {
    let mut out: Vec<DeviceSummary> = Vec::with_capacity(devices.len());
    for device in devices {
        match out.iter_mut().find(|known| known.udid == device.udid) {
            Some(known) => {
                if known.connection != ConnectionKind::Usb
                    && device.connection == ConnectionKind::Usb
                {
                    *known = device;
                }
            }
            None => out.push(device),
        }
    }
    out
}

async fn connect_usbmuxd() -> Result<UsbmuxdConnection, QlError> {
    UsbmuxdAddr::from_env_var()
        .unwrap_or_default()
        .connect(0)
        .await
        .map_err(map_idevice_error)
}

async fn resolve_provider(udid: &str) -> Result<idevice::provider::UsbmuxdProvider, QlError> {
    let mut conn = connect_usbmuxd().await?;
    let devices = conn.get_devices().await.map_err(map_idevice_error)?;
    let dev = devices
        .iter()
        .find(|d| d.udid == udid && matches!(d.connection_type, Connection::Usb))
        .or_else(|| devices.iter().find(|d| d.udid == udid))
        .cloned()
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::DeviceTransportError,
                format!("device {} not connected", ql_types::redact_identifier(udid)),
                true,
            )
            .with_raw_code("NO_ROUTE")
        })?;
    Ok(dev.to_provider(UsbmuxdAddr::from_env_var().unwrap_or_default(), LABEL))
}

// Retry only while opening the transport. No file transfer or installation
// has started at this point. Re-enumerate on every attempt so USB can take over.
async fn retry_transport<T, F, Fut>(
    cancel: &CancellationToken,
    timeout: Duration,
    delay: Duration,
    mut connect: F,
    waiting: impl FnOnce(),
) -> Result<T, QlError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, QlError>>,
{
    let mut notify = Some(waiting);
    let mut reason = "No response from the device service";
    let result = with_cancel_timeout(
        cancel,
        timeout,
        "Device unavailable. Unlock it and check Wi-Fi or reconnect via USB, then retry.",
        async {
            loop {
                match connect().await {
                    Err(e)
                        if e.retryable
                            && matches!(
                                e.code,
                                ErrorCode::DeviceTransportError | ErrorCode::DeviceWifiAsleep
                            ) =>
                    {
                        reason = match e.raw_code.as_deref() {
                            Some("NO_ROUTE") => "macOS no longer lists this device in usbmuxd",
                            Some("AFC") => {
                                "Device found but the file transfer service (AFC) did not open"
                            }
                            _ => "Could not query the macOS device service (usbmuxd)",
                        };
                        invalidate_cache();
                        if let Some(notify) = notify.take() {
                            notify();
                        }
                        tokio::time::sleep(delay).await;
                    }
                    result => return result,
                }
            }
        },
    )
    .await;
    result.map_err(|mut error| {
        if error.code == ErrorCode::DeviceWifiAsleep {
            error.message = format!(
                "{reason} after {} s. Unlock the device or connect via USB and retry.",
                timeout.as_secs()
            );
        }
        error
    })
}

async fn open_transport(
    udid: &str,
    cancel: &CancellationToken,
    progress: Option<&ProgressCallback>,
) -> Result<(idevice::provider::UsbmuxdProvider, AfcClient), QlError> {
    let timeout = if progress.is_some() {
        AFC_OP_TIMEOUT
    } else {
        Duration::from_secs(8)
    };
    retry_transport(
        cancel,
        timeout,
        Duration::from_secs(1),
        || async {
            // macOS usbmuxd owns the Wi-Fi heartbeat. Starting another
            // heartbeat session here can interfere with the system route.
            let provider = resolve_provider(udid).await?;
            let afc = AfcClient::connect(&provider).await.map_err(|err| {
                let error = map_idevice_error(err);
                if error.code == ErrorCode::DeviceLocked {
                    QlError::new(
                        ErrorCode::DeviceLocked,
                        "Device locked. Unlock it and retry.",
                        true,
                    )
                } else {
                    error.with_raw_code("AFC")
                }
            })?;
            Ok((provider, afc))
        },
        || {
            if let Some(progress) = progress {
                progress(InstallProgress {
                    stage: "uploading".into(),
                    percent: 0,
                    message: "Waiting for device to reconnect. Unlock it or connect via USB."
                        .into(),
                });
            }
        },
    )
    .await
}

async fn prepare_staging(afc: &mut AfcClient, cancel: &CancellationToken) {
    let _ = with_cancel_timeout(cancel, AFC_OP_TIMEOUT, "AFC mkdir timed out", async {
        let _ = afc.mk_dir("PublicStaging").await;
        Ok(())
    })
    .await;
    cleanup_stale_uploads(afc).await;
}

async fn open_staged_ipa<'a>(
    afc: &'a mut AfcClient,
    remote_path: &str,
    cancel: &CancellationToken,
) -> Result<FileDescriptor<'a>, QlError> {
    with_cancel_timeout(
        cancel,
        AFC_OP_TIMEOUT,
        "Timed out creating staged IPA on device",
        async {
            afc.open(remote_path, AfcFopenMode::WrOnly)
                .await
                .map_err(map_idevice_error)
        },
    )
    .await
}

async fn finish_staged_upload(
    remote_file: FileDescriptor<'_>,
    upload: Result<(), QlError>,
    cancel: &CancellationToken,
) -> Result<(), QlError> {
    if let Err(error) = upload {
        let _ = tokio::time::timeout(Duration::from_secs(5), remote_file.close()).await;
        return Err(error);
    }
    with_cancel_timeout(
        cancel,
        AFC_OP_TIMEOUT,
        "Timed out closing staged IPA on device",
        async { remote_file.close().await.map_err(map_idevice_error) },
    )
    .await
}

async fn install_staged_ipa(
    afc: &mut AfcClient,
    provider: &idevice::provider::UsbmuxdProvider,
    remote_path: &str,
    progress: ProgressCallback,
    cancel: &CancellationToken,
) -> Result<(), QlError> {
    let outcome = async {
        let mut installation = with_cancel_timeout(
            cancel,
            AFC_OP_TIMEOUT,
            "Timed out connecting to installation_proxy on device",
            async {
                InstallationProxyClient::connect(provider)
                    .await
                    .map_err(map_idevice_error)
            },
        )
        .await?;
        progress(InstallProgress {
            stage: "installing".to_owned(),
            percent: 0,
            message: "Installing on device".to_owned(),
        });
        with_cancel_timeout(
            cancel,
            INSTALL_PROXY_TIMEOUT,
            "Device installation timed out",
            async {
                installation
                    .install_with_callback(
                        remote_path,
                        None,
                        |(percent, callback): (u64, ProgressCallback)| async move {
                            callback(InstallProgress {
                                stage: "installing".to_owned(),
                                percent: percent.min(100) as u8,
                                message: format!("Installing {percent}%"),
                            });
                        },
                        progress,
                    )
                    .await
                    .map_err(map_install_error)
            },
        )
        .await
    }
    .await;
    remove_staged_ipa(afc, remote_path).await;
    outcome
}

/// Marks errors that installd reported as the outcome of an installation request.
/// Any other failure after the request may leave the device state unknown.
pub const INSTALLD_VERDICT: &str = "INSTALLD";

/// Whether installd itself reported this failure, so the device kept its previous app.
pub fn is_install_verdict(error: &QlError) -> bool {
    error.raw_code.as_deref() == Some(INSTALLD_VERDICT)
}

fn map_install_error(err: idevice::IdeviceError) -> QlError {
    use idevice::services::installation_proxy::InstallationProxyError;

    let verdict = matches!(
        err,
        idevice::IdeviceError::InstallationProxy(InstallationProxyError::OperationFailed(_))
    );
    let error = map_idevice_error(err);
    if verdict {
        error.with_raw_code(INSTALLD_VERDICT)
    } else {
        error
    }
}

async fn remove_staged_ipa(afc: &mut AfcClient, remote_path: &str) {
    let _ = tokio::time::timeout(Duration::from_secs(5), afc.remove(remote_path)).await;
}

async fn cleanup_stale_uploads(afc: &mut AfcClient) {
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        let Ok(entries) = afc.list_dir("PublicStaging").await else {
            return;
        };
        let stale_before = chrono::Utc::now().naive_utc() - chrono::Duration::hours(24);
        for name in entries {
            let Some(is_ipa) = streaming_staging_entry(&name) else {
                continue;
            };
            let path = format!("PublicStaging/{name}");
            let Ok(info) = afc.get_file_info(&path).await else {
                continue;
            };
            if info.modified >= stale_before {
                continue;
            }
            match (is_ipa, info.st_ifmt.as_str()) {
                (true, "S_IFREG") => {
                    let _ = afc.remove(&path).await;
                }
                (false, "S_IFDIR") => {
                    let _ = afc.remove_all(&path).await;
                }
                _ => {}
            }
        }
    })
    .await;
}

fn validate_remote_staging_name(name: &str) -> Result<(), QlError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(QlError::new(
            ErrorCode::IpaPathTraversalBlocked,
            "invalid device staging filename",
            false,
        ));
    }
    Ok(())
}

fn streaming_staging_entry(name: &str) -> Option<bool> {
    let (suffix, dir_allowed) = if let Some(rest) = name.strip_prefix("ql-dyn-") {
        (rest, true)
    } else {
        (name.strip_prefix("ql-signed-")?, false)
    };
    let is_ipa = suffix.ends_with(".ipa");
    if !is_ipa && !dir_allowed {
        return None;
    }
    let id = suffix.strip_suffix(".ipa").unwrap_or(suffix);
    let parsed = uuid::Uuid::parse_str(id).ok()?;
    (id == parsed.hyphenated().to_string()).then_some(is_ipa)
}

/// Maps `idevice::IdeviceError` to Quantloadly's stable error taxonomy (§10).
pub fn map_idevice_error(err: idevice::IdeviceError) -> QlError {
    let msg = err.to_string();
    map_idevice_message(&msg)
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == needle)
}

fn map_idevice_message(msg: &str) -> QlError {
    let lower = msg.to_lowercase();
    let (code, retryable) = if lower.contains("maximumnumberofinstalledapps")
        || lower.contains("0xe8008022")
        || lower.contains("maximum number of installed")
    {
        (ErrorCode::AppleActiveAppLimitReached, false)
    } else if lower.contains("invalidhostid")
        || lower.contains("pairrecord")
        || lower.contains("not paired")
        || lower.contains("unpaired")
        || contains_word(&lower, "pair")
        || contains_word(&lower, "pairing")
    {
        (ErrorCode::DeviceUntrusted, false)
    } else if lower.contains("0xe800001a")
        || lower.contains("passwordprotected")
        || lower.contains("device locked")
        || lower.contains("is locked")
        || lower.contains("passcode")
        || contains_word(&lower, "locked")
    {
        (ErrorCode::DeviceLocked, true)
    } else if lower.contains("developer mode") || lower.contains("developermode") {
        (ErrorCode::DeviceDeveloperModeDisabled, false)
    } else if lower.contains("installprohibited") {
        (ErrorCode::DeviceInstallProhibited, false)
    } else if lower.contains("incorrectarchitecture") || lower.contains("thinning") {
        (ErrorCode::DeviceUnsupportedArchitecture, false)
    } else if lower.contains("nospace") || contains_word(&lower, "disk") {
        (ErrorCode::DeviceInsufficientStorage, false)
    } else if lower.contains("ehostunreach") || lower.contains("timed out") {
        (ErrorCode::DeviceWifiAsleep, true)
    } else {
        warn!(error = %msg, "unclassified idevice error");
        (ErrorCode::DeviceTransportError, true)
    };
    QlError::new(code, msg, retryable)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reconnect_retries_transient_routes_and_notifies_once() {
        let mut attempts = 0;
        let mut notified = 0;
        let route = retry_transport(
            &CancellationToken::new(),
            Duration::from_secs(1),
            Duration::ZERO,
            || {
                attempts += 1;
                std::future::ready(match attempts {
                    1 => Err(QlError::new(ErrorCode::DeviceTransportError, "gone", true)),
                    2 => Err(QlError::new(ErrorCode::DeviceWifiAsleep, "asleep", true)),
                    _ => Ok(ConnectionKind::Usb),
                })
            },
            || notified += 1,
        )
        .await
        .unwrap();
        assert_eq!((route, attempts, notified), (ConnectionKind::Usb, 3, 1));
    }

    #[tokio::test]
    async fn silent_device_query_ends_before_the_ipc_deadline() {
        assert!(DEVICE_QUERY_TIMEOUT < Duration::from_secs(45));
        let error = device_query(
            Duration::from_millis(20),
            std::future::pending::<Result<(), QlError>>(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::DeviceWifiAsleep);
        assert!(error.retryable);
    }

    #[tokio::test]
    async fn reconnect_distinguishes_lost_route_from_afc_and_locked_device() {
        let locked = map_idevice_message("0xe800001a");
        assert_eq!(locked.code, ErrorCode::DeviceLocked);
        assert!(locked.retryable);
        for (code, expected) in [
            ("NO_ROUTE", "no longer lists"),
            ("AFC", "file transfer service"),
        ] {
            let error = retry_transport(
                &CancellationToken::new(),
                Duration::from_millis(15),
                Duration::from_secs(5),
                || {
                    std::future::ready(Err::<(), _>(
                        QlError::new(ErrorCode::DeviceTransportError, "private details", true)
                            .with_raw_code(code),
                    ))
                },
                || {},
            )
            .await
            .unwrap_err();
            assert!(error.message.contains(expected));
            assert!(!error.message.contains("private details"));
        }
    }

    /// Read-only hardware check. Provide the last four UDID characters,
    /// and keep USB disconnected to exercise the Wi-Fi route.
    #[tokio::test]
    #[ignore = "requires a paired Wi-Fi device and QL_WIFI_SUFFIX"]
    async fn live_wifi_refresh_connection_survives_signing_delay() {
        let suffix = std::env::var("QL_WIFI_SUFFIX").unwrap();
        assert_eq!(suffix.len(), 4);
        let service = IdeviceService::new();
        let matches: Vec<_> = service
            .list_devices()
            .await
            .unwrap()
            .into_iter()
            .filter(|d| d.connection == ConnectionKind::Wifi && d.udid.ends_with(&suffix))
            .collect();
        assert_eq!(matches.len(), 1, "expected one matching Wi-Fi device");
        let udid = &matches[0].udid;
        let cancel = CancellationToken::new();
        service.prepare_refresh(udid, &cancel).await.unwrap();
        tokio::time::sleep(Duration::from_secs(25)).await;
        service.prepare_refresh(udid, &cancel).await.unwrap();
        assert!(
            service
                .list_devices()
                .await
                .unwrap()
                .iter()
                .any(|d| d.udid == *udid && d.connection == ConnectionKind::Wifi)
        );
    }

    #[tokio::test]
    async fn reconnect_stops_on_cancel_timeout_or_trust_error() {
        let cancel = CancellationToken::new();
        let lost = || {
            std::future::ready(Err::<(), _>(QlError::new(
                ErrorCode::DeviceTransportError,
                "gone",
                true,
            )))
        };
        let long = Duration::from_secs(30);
        let error = retry_transport(
            &cancel,
            long,
            long,
            || {
                std::future::ready(Err::<(), _>(QlError::new(
                    ErrorCode::DeviceUntrusted,
                    "trust",
                    false,
                )))
            },
            || panic!("unexpected retry"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::DeviceUntrusted);
        let error = retry_transport(&cancel, Duration::from_millis(10), long, lost, || {})
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::DeviceWifiAsleep);
        assert!(error.retryable);
        let error = retry_transport(&cancel, long, long, lost, || cancel.cancel())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::JobCancelled);
    }

    #[tokio::test]
    async fn with_cancel_timeout_aborts_on_cancel_and_timeout() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = with_cancel_timeout(
            &cancel,
            Duration::from_secs(10),
            "should not timeout",
            async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok::<(), QlError>(())
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::JobCancelled);

        let active = CancellationToken::new();
        let timeout_err = with_cancel_timeout(
            &active,
            Duration::from_millis(20),
            "timed out waiting for device",
            async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok::<(), QlError>(())
            },
        )
        .await
        .unwrap_err();
        assert_eq!(timeout_err.code, ErrorCode::DeviceWifiAsleep);
        assert!(timeout_err.retryable);
    }
    #[test]
    fn pairing_destinations_must_stay_in_documents() {
        assert!(validate_pairing_destination("pairing.mobiledevicepairing").is_ok());
        assert!(validate_pairing_destination("Config/pairing.mobiledevicepairing").is_ok());
        for path in [
            "",
            "/file",
            "Config/",
            "Config/./file",
            "../file",
            "Config//file",
            "a\0b",
        ] {
            assert!(validate_pairing_destination(path).is_err());
        }
    }
    #[test]
    fn stale_sweep_only_recognizes_quantloadly_streaming_names() {
        let id = "09fce66d-f5c5-42db-b8c9-24d8db0da190";
        assert_eq!(
            streaming_staging_entry(&format!("ql-dyn-{id}.ipa")),
            Some(true)
        );
        assert_eq!(
            streaming_staging_entry(&format!("ql-dyn-{id}")),
            Some(false)
        );
        assert_eq!(
            streaming_staging_entry(&format!("ql-signed-{id}.ipa")),
            Some(true)
        );
        assert_eq!(streaming_staging_entry(&format!("ql-signed-{id}")), None);
        assert_eq!(streaming_staging_entry("ql-dyn-unrelated.ipa"), None);
        assert_eq!(streaming_staging_entry("another-app.ipa"), None);
        assert!(validate_remote_staging_name("ql-dyn-ok.ipa").is_ok());
        assert!(validate_remote_staging_name("../escape.ipa").is_err());
        assert!(validate_remote_staging_name("dir/file.ipa").is_err());
        assert!(validate_remote_staging_name("").is_err());
    }

    #[test]
    fn duplicate_transports_collapse_to_one_preferred_route() {
        let summary = |udid: &str, connection| DeviceSummary {
            udid: udid.to_owned(),
            name: format!("device-{udid}"),
            product_type: None,
            ios_version: None,
            architecture: None,
            connection,
            paired: false,
            developer_mode_enabled: None,
        };
        let deduped = dedupe_devices(vec![
            summary("same", ConnectionKind::Wifi),
            summary("other", ConnectionKind::Usb),
            summary("same", ConnectionKind::Usb),
        ]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].udid, "same");
        assert_eq!(deduped[0].connection, ConnectionKind::Usb);
        assert_eq!(deduped[1].udid, "other");

        let wifi_only = dedupe_devices(vec![
            summary("same", ConnectionKind::Wifi),
            summary("same", ConnectionKind::Wifi),
        ]);
        assert_eq!(wifi_only.len(), 1);
        assert_eq!(wifi_only[0].connection, ConnectionKind::Wifi);
    }

    #[test]
    fn only_installd_responses_are_reported_as_installation_verdicts() {
        use idevice::services::installation_proxy::InstallationProxyError;

        let verdict = map_install_error(idevice::IdeviceError::InstallationProxy(
            InstallationProxyError::OperationFailed("ApplicationVerificationFailed".into()),
        ));
        assert_eq!(verdict.raw_code.as_deref(), Some(INSTALLD_VERDICT));
        for transport in [
            idevice::IdeviceError::DeviceLocked,
            idevice::IdeviceError::Socket(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
            idevice::IdeviceError::NoEstablishedConnection,
        ] {
            assert_eq!(map_install_error(transport).raw_code, None);
        }
    }

    #[test]
    fn maps_active_app_limit_and_avoids_false_pair_or_locked_substrings() {
        let limit = map_idevice_message("InstallFailed: MaximumNumberOfInstalledApps (0xe8008022)");
        assert_eq!(limit.code, ErrorCode::AppleActiveAppLimitReached);
        assert!(!limit.retryable);

        let repair = map_idevice_message("Could not repair connection");
        assert_eq!(repair.code, ErrorCode::DeviceTransportError);

        let unlocked = map_idevice_message("Session unlocked cleanly but transport dropped");
        assert_eq!(unlocked.code, ErrorCode::DeviceTransportError);

        let locked = map_idevice_message("Device is locked with passcode");
        assert_eq!(locked.code, ErrorCode::DeviceLocked);

        let pair = map_idevice_message("InvalidHostID: pair record rejected");
        assert_eq!(pair.code, ErrorCode::DeviceUntrusted);
    }
}
