//! `devices.*` and `device.*` methods.
use super::dispatch::{Answer, DEVICE, JOB, OrRefuse, Refusal, flag, ok, required_text, text};
use super::*;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ql_device::{ConnectionKind, DeviceService, DeviceSummary, IdeviceService, local_mac};

pub(super) async fn list() -> Value {
    let (mut devices, device_error) = match IdeviceService::new().list_devices().await {
        Ok(devices) => (devices, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    if let Some(mac_udid) = tokio::task::spawn_blocking(local_mac::local_mac_udid)
        .await
        .ok()
        .flatten()
    {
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
    json!({ "devices": devices, "device_error": device_error })
}

pub(super) async fn list_apps(params: &Value) -> Answer {
    let udid = required_text(params, "udid")?;
    let udid_owned = udid.to_owned();
    if let Ok(Some(apps)) = tokio::task::spawn_blocking(move || {
        (local_mac::local_mac_udid().as_deref() == Some(udid_owned.as_str()))
            .then(|| local_mac::list_wrapped_ios_apps(Path::new("/Applications")))
    })
    .await
    {
        return Ok(json!({ "apps": apps }));
    }
    let apps = IdeviceService::new()
        .list_installed_apps(udid)
        .await
        .or_refuse(DEVICE)?;
    Ok(json!({ "apps": apps }))
}

pub(super) async fn export_pairing(params: &Value) -> Answer {
    let udid = required_text(params, "udid")?;
    if flag(params, "confirmed") != Some(true) {
        return Err(Refusal::invalid(
            "Pairing export requires explicit confirmation",
        ));
    }
    let pairing = IdeviceService::new()
        .export_pairing_file(udid)
        .await
        .or_refuse(DEVICE)?;
    Ok(json!({ "pairing_base64": STANDARD.encode(pairing) }))
}

pub(super) async fn inject_pairing(params: &Value) -> Answer {
    let (Some(udid), Some(bundle_id), Some(remote_path), Some(data)) = (
        text(params, "udid"),
        text(params, "bundle_id"),
        text(params, "remote_path"),
        text(params, "data_base64"),
    ) else {
        return Err(Refusal::invalid(
            "missing required params: udid, bundle_id, remote_path, data_base64",
        ));
    };
    let pairing = STANDARD
        .decode(data)
        .map_err(|e| Refusal::invalid(format!("invalid base64: {e}")))?;
    IdeviceService::new()
        .inject_pairing_file(udid, bundle_id, remote_path, &pairing)
        .await
        .or_refuse(DEVICE)?;
    Ok(ok())
}

pub(super) fn start_syslog(
    params: &Value,
    state: &Arc<ServerState>,
    tx: mpsc::Sender<String>,
) -> Answer {
    let udid = required_text(params, "udid")?.to_owned();
    let stream_id = Uuid::new_v4().to_string();
    let cancel = state.register_syslog(&stream_id).or_refuse(JOB)?;
    let guard = SyslogSlotGuard::new(Arc::clone(state), stream_id.clone());
    tokio::spawn(relay_syslog(guard, udid, stream_id.clone(), cancel, tx));
    Ok(json!({ "stream_id": stream_id }))
}

/// Forwards log lines until either side ends the stream.
async fn relay_syslog(
    _guard: SyslogSlotGuard,
    udid: String,
    stream_id: String,
    cancel: CancellationToken,
    tx: mpsc::Sender<String>,
) {
    let (line_tx, mut lines) = mpsc::channel::<String>(256);
    let cancel_relay = cancel.clone();
    let relay = tokio::spawn(async move {
        let device = IdeviceService::new();
        tokio::select! {
            () = cancel_relay.cancelled() => Ok(()),
            result = device.stream_syslog(&udid, line_tx, cancel_relay.clone()) => result,
        }
    });
    loop {
        let line = tokio::select! {
            () = tx.closed() => break,
            () = cancel.cancelled() => break,
            next = lines.recv() => next,
        };
        let Some(line) = line else { break };
        let notification = RpcNotification {
            jsonrpc: "2.0",
            method: "device.syslog".to_owned(),
            params: json!({ "stream_id": stream_id, "line": line }),
        };
        if let Ok(encoded) = serde_json::to_string(&notification) {
            tokio::select! {
                () = cancel.cancelled() => break,
                result = tx.send(encoded) => {
                    if result.is_err() {
                        break;
                    }
                }
            }
        }
    }
    cancel.cancel();
    let _ = relay.await;
}

pub(super) fn stop_syslog(params: &Value, state: &ServerState) -> Answer {
    let stream_id = required_text(params, "stream_id")?;
    if let Some(stream) = state.lock_syslog().get(stream_id) {
        stream.cancel();
    }
    Ok(ok())
}
