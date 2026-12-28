use super::*;

pub(super) async fn dispatch_request(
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
                "supports_anisette_server_lists": true, "supports_install_identity":true,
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
            let udid_owned = udid.to_owned();
            if let Ok(Some(apps)) = tokio::task::spawn_blocking(move || {
                (local_mac::local_mac_udid().as_deref() == Some(udid_owned.as_str()))
                    .then(|| local_mac::list_wrapped_ios_apps(Path::new("/Applications")))
            })
            .await
            {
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
            let store = Arc::clone(&state.store);
            let apple_id_owned = apple_id.to_owned();
            let sign_out = req.method == "accounts.signOut";
            let result = run_blocking(move || {
                if sign_out {
                    ql_core::sign_out_account(&store, &apple_id_owned)
                } else {
                    ql_core::remove_account(&store, &apple_id_owned)
                }
            })
            .await;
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
            let store = Arc::clone(&state.store);
            let app_id_owned = app_id.to_owned();
            match run_blocking(move || store.set_managed_app_auto_refresh(&app_id_owned, enabled))
                .await
            {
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
            let store = Arc::clone(&state.store);
            let app_id_owned = app_id.to_owned();
            match run_blocking(move || ql_core::remove_managed_app(&store, &app_id_owned)).await {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "anisette.reset" => {
            let store = Arc::clone(&state.store);
            match run_blocking(move || store.delete_setting("anisette_v3_state")).await {
                Ok(()) => Some(ok_response(id, json!({ "ok": true, "reset_state": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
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
            let cancel = match state.register_syslog(&stream_id) {
                Ok(cancel) => cancel,
                Err(error) => return Some(domain_error_response(id, -32060, error)),
            };

            let udid_owned = udid.to_owned();
            let sid_bg = stream_id.clone();
            let state_bg = Arc::clone(&state);
            let tx_bg = tx.clone();
            tokio::spawn(async move {
                let _guard = SyslogSlotGuard::new(state_bg, sid_bg.clone());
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
            if let Some(tok) = state.lock_syslog().get(stream_id) {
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
            let store = Arc::clone(&state.store);
            let job_id_check = job_id.clone();
            if matches!(
                run_blocking(move || store.job_status::<JobStatus>(&job_id_check)).await,
                Ok(Some(_))
            ) {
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
            let (guard, cancel) = match state.register_tracked_job(&job_id).await {
                Ok(Some(slot)) => slot,
                Ok(None) => return Some(ok_response(id, json!({ "job_id": job_id }))),
                Err(error) => return Some(domain_error_response(id, -32060, error)),
            };

            let job_id_bg = job_id.clone();
            let state_bg = Arc::clone(&state);
            tokio::spawn(async move {
                let _guard = guard;
                let svc = ql_device::IdeviceService::new();
                let (progress, callback) = JobProgress::new(
                    &job_id_bg,
                    &tx,
                    Some(state_bg.store.clone()),
                    !job_req.install_on_local_mac,
                );
                let result =
                    ql_core::run_sideload_job(job_req, &state_bg.store, &svc, callback, cancel)
                        .await;
                progress.finish(result.map(|_| ())).await;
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
            let state_bg = Arc::clone(&state);
            let job_id_owned = job_id.to_owned();
            let result = run_blocking(move || {
                state_bg
                    .store
                    .job_status::<JobStatus>(&job_id_owned)
                    .map(|maybe_status| {
                        maybe_status.map(|status| {
                            let active = state_bg.lock_jobs().contains_key(&job_id_owned);
                            status.response(&job_id_owned, active)
                        })
                    })
            })
            .await;
            match result {
                Ok(Some(payload)) => Some(ok_response(id, payload)),
                Ok(None) => Some(error_response(
                    id,
                    -32060,
                    "The job has no saved status",
                    ErrorCode::JobNotFound,
                )),
                Err(error) => Some(domain_error_response(id, -32060, error)),
            }
        }
        "settings.get" => match load_settings_async(&state.store).await {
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
            let store = Arc::clone(&state.store);
            match run_blocking(move || {
                store.save_app_settings(&settings, settings.auto_refresh_enabled)
            })
            .await
            {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "accounts.list" => {
            let store = Arc::clone(&state.store);
            match run_blocking(move || store.list_accounts()).await {
                Ok(accounts) => Some(ok_response(id, json!({ "accounts": accounts }))),
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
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
            let store = Arc::clone(&state.store);
            match run_blocking(move || store.upsert_account(&acct)).await {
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
            let settings = match load_settings_async(&state.store).await {
                Ok(settings) => settings,
                Err(error) => return Some(domain_error_response(id, -32030, error)),
            };
            match ql_core::list_developer_teams(&state.store, &settings, apple_id).await {
                Ok(teams) => Some(ok_response(id, json!({ "teams": teams }))),
                Err(error) => Some(domain_error_response(id, -32040, error)),
            }
        }
        "accounts.listCertificates" => {
            let Some(apple_id) = req.params.get("apple_id").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing Apple ID",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let team_id = req.params.get("team_id").and_then(Value::as_str);
            let settings = match load_settings_async(&state.store).await {
                Ok(settings) => settings,
                Err(error) => return Some(domain_error_response(id, -32030, error)),
            };
            match ql_core::list_account_certificates(&state.store, &settings, apple_id, team_id)
                .await
            {
                Ok(certificates) => Some(ok_response(id, json!({ "certificates": certificates }))),
                Err(error) => Some(domain_error_response(id, -32040, error)),
            }
        }
        "accounts.revokeCertificate" => {
            if req.params.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Some(error_response(
                    id,
                    -32602,
                    "Certificate revocation requires explicit confirmation",
                    ErrorCode::IpcProtocolError,
                ));
            }
            let (Some(apple_id), Some(serial_number)) = (
                req.params.get("apple_id").and_then(Value::as_str),
                req.params.get("serial_number").and_then(Value::as_str),
            ) else {
                return Some(error_response(
                    id,
                    -32602,
                    "missing required params: apple_id, serial_number",
                    ErrorCode::IpcProtocolError,
                ));
            };
            let team_id = req.params.get("team_id").and_then(Value::as_str);
            let settings = match load_settings_async(&state.store).await {
                Ok(settings) => settings,
                Err(error) => return Some(domain_error_response(id, -32030, error)),
            };
            match ql_core::revoke_account_certificate(
                &state.store,
                &settings,
                apple_id,
                team_id,
                serial_number,
            )
            .await
            {
                Ok(()) => Some(ok_response(id, json!({ "ok": true }))),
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
            match ql_core::start_apple_login(&state.store, &settings, apple_id, &pw, prefer_sms)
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
                result = ql_core::complete_apple_2fa(&state.store, &settings, &mut pending, code) => result,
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
                    if err.code == ErrorCode::AppleSessionExpired {
                        state.pending_2fa.cancel(session_id).await;
                    } else {
                        state.pending_2fa.finish(session_id, Some(pending)).await;
                    }
                    Some(domain_error_response(id, -32040, err))
                }
            }
        }
        "apps.list" => {
            let store = Arc::clone(&state.store);
            let response_id = id.clone();
            match run_blocking(move || refresh::inventory(&store, response_id)).await {
                Ok(encoded) => {
                    let _ = tx.send(encoded).await;
                    None
                }
                Err(err) => Some(domain_error_response(id, -32030, err)),
            }
        }
        "profile.status" => match ql_apple::profile::ProtocolProfile::active() {
            Ok(p) => Some(ok_response(id, json!(p))),
            Err(err) => Some(domain_error_response(id, -32030, err)),
        },
        "anisette.status" => {
            let settings = match load_settings_async(&state.store).await {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let status = ql_anisette::AnisetteStatus {
                active_mode: settings.anisette_mode,
                active_provider: "Remote Anisette v3".to_owned(),
                origin: None,
                available: settings.has_remote_consent(),
                remote_consent_accepted: settings.has_remote_consent(),
            };
            Some(ok_response(id, json!(status)))
        }
        "anisette.checkServer" => {
            let settings = match load_settings_async(&state.store).await {
                Ok(settings) => settings,
                Err(err) => return Some(domain_error_response(id, -32030, err)),
            };
            let servers = settings.effective_anisette_servers();
            let provider = match ql_anisette::RemoteV3AnisetteProvider::new_with_options(
                servers,
                settings.has_remote_consent(),
                settings.allow_custom_local_anisette,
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
        "refresh.now" => refresh::start(req.params, id, state, tx).await,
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
            let cancel = match state.register_job(&job_id) {
                Ok(cancel) => cancel,
                Err(error) => return Some(domain_error_response(id, -32060, error)),
            };

            let job_id_bg = job_id.clone();
            let state_bg = Arc::clone(&state);
            tokio::spawn(async move {
                let _guard = JobSlotGuard::new(Arc::clone(&state_bg), job_id_bg.clone());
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
            let found = if let Some(token) = state.lock_jobs().get(job_id) {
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
