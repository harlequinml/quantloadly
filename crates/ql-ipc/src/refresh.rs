//! Auto-Refresh admission and GUI inventory.
use super::*;

#[derive(Serialize)]
struct AppRow<'a> {
    id: &'a str,
    device_udid: &'a str,
    apple_id: &'a str,
    team_id: &'a str,
    original_bundle_id: &'a str,
    signed_bundle_id: &'a str,
    app_name: &'a str,
    signing_mode: &'a str,
    cert_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    profile_expires_at: chrono::DateTime<chrono::Utc>,
    auto_refresh: bool,
    last_refreshed_at: Option<chrono::DateTime<chrono::Utc>>,
    last_error: Option<&'a str>,
    status: &'a str,
    effective_expiry: chrono::DateTime<chrono::Utc>,
    next_refresh: Option<chrono::DateTime<chrono::Utc>>,
    cache_bytes: u64,
}

#[derive(Serialize)]
struct Inventory<'a> {
    apps: Vec<AppRow<'a>>,
    installations: Vec<ql_store::Installation>,
    history: Vec<ql_store::HistoryEntry>,
}

#[derive(Serialize)]
struct InventoryResponse<'a> {
    jsonrpc: &'static str,
    id: Value,
    result: Inventory<'a>,
}

pub(super) fn inventory(store: &ql_store::StateStore, id: Value) -> Result<String, QlError> {
    let local = ql_device::local_mac::local_mac_udid();
    let settings = load_settings(store)?;
    let records = store.list_managed_apps()?;
    let mut apps = Vec::with_capacity(records.len());
    let mut installed = store.installations()?;
    let mut known: std::collections::HashSet<_> = installed
        .iter()
        .filter(|i| i.team_id.is_some())
        .map(|i| (i.device_udid.as_str(), i.signed_bundle_id.as_str()))
        .collect();
    let mut legacy = Vec::new();
    for app in &records {
        if local
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(&app.device_udid))
        {
            continue;
        }
        if known.insert((&app.device_udid, &app.signed_bundle_id)) {
            legacy.push(ql_core::from_managed(app));
        }
        let pending = store.install_pending(app)?;
        let next = match ql_core::next_refresh_for_inventory(store, app, &settings, pending) {
            Ok(next) => next,
            Err(err) if err.code == ErrorCode::ConfigInvalid => None,
            Err(err) => return Err(err),
        };
        // Only project public fields. Never copy the recipe or private cache path into JSON.
        apps.push(AppRow {
            id: &app.id,
            device_udid: &app.device_udid,
            apple_id: &app.apple_id,
            team_id: &app.team_id,
            original_bundle_id: &app.original_bundle_id,
            signed_bundle_id: &app.signed_bundle_id,
            app_name: &app.app_name,
            signing_mode: &app.signing_mode,
            cert_expires_at: app.cert_expires_at,
            profile_expires_at: app.profile_expires_at,
            auto_refresh: app.auto_refresh,
            last_refreshed_at: app.last_refreshed_at,
            last_error: if pending {
                Some("Check the installed version on your device before replacing the saved IPA.")
            } else {
                app.last_error.as_deref()
            },
            status: if pending { "pending" } else { &app.status },
            effective_expiry: app.expires_at(),
            next_refresh: next,
            cache_bytes: ql_core::cached_bytes(app),
        });
    }
    installed.extend(legacy);
    let response = InventoryResponse {
        jsonrpc: "2.0",
        id,
        result: Inventory {
            apps,
            installations: installed,
            history: store.history()?,
        },
    };
    serde_json::to_string(&response)
        .map_err(|e| QlError::new(ErrorCode::Internal, e.to_string(), false))
}

pub(super) async fn start(
    params: Value,
    id: Value,
    state: Arc<ServerState>,
    tx: mpsc::Sender<String>,
) -> Option<RpcResponse> {
    let job_id = match jobs::request_id(&params) {
        Ok(v) => v,
        Err(e) => return Some(domain_error_response(id, -32602, e)),
    };
    let duplicate = || {
        Some(ok_response(
            id.clone(),
            json!({"due_count":0,"started":true,"job_id":job_id}),
        ))
    };
    let store_bg = Arc::clone(&state.store);
    let job_id_check = job_id.clone();
    if matches!(
        run_blocking(move || store_bg.job_status::<JobStatus>(&job_id_check)).await,
        Ok(Some(_))
    ) {
        return duplicate();
    }
    let force = params
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let app = match params.get("app_id") {
        None => None,
        Some(Value::String(v)) if !v.is_empty() => Some(v.as_str()),
        _ => {
            return Some(error_response(
                id,
                -32602,
                "invalid app_id",
                ErrorCode::IpcProtocolError,
            ));
        }
    };
    let settings = match load_settings_async(&state.store).await {
        Ok(v) => v,
        Err(e) => return Some(domain_error_response(id, -32030, e)),
    };
    let svc = ql_device::IdeviceService::new();
    let plan = match ql_core::plan_refresh(&state.store, &settings, &svc, force, app).await {
        Ok(plan) => plan,
        Err(e) => return Some(domain_error_response(id, -32050, e)),
    };
    let ids: Vec<_> = plan.candidates.iter().map(|a| a.id.clone()).collect();
    if ids.is_empty() {
        return Some(ok_response(
            id,
            json!({"started":false,"due_count":0,"due_app_ids":[],"waiting_for_device":plan.disconnected>0}),
        ));
    }
    let cancel = match state.register_tracked_job(&job_id).await {
        Ok(Some(token)) => token,
        Ok(None) => return duplicate(),
        Err(e) => return Some(domain_error_response(id, -32060, e)),
    };
    let response = ok_response(
        id,
        json!({"due_count":ids.len(),"started":true,"job_id":job_id,"due_app_ids":ids}),
    );
    tokio::spawn(async move {
        let _guard = JobSlotGuard::new(Arc::clone(&state), job_id.clone());
        let (progress, callback) = JobProgress::new(&job_id, &tx, Some(state.store.clone()));
        let result =
            ql_core::execute_refresh(&state.store, &settings, &svc, callback, cancel, plan).await;
        progress.finish(result.map(|_| ())).await;
    });
    Some(response)
}
