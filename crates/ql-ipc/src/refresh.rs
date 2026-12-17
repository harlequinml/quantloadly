//! Auto-Refresh admission and GUI inventory.
use super::*;

pub(super) fn inventory(store: &ql_store::StateStore) -> Result<Value, QlError> {
    let local = ql_device::local_mac::local_mac_udid();
    let settings = load_settings(store)?;
    let mut apps = vec![];
    let mut installed = store.installations()?;
    for app in store.list_managed_apps()? {
        if local.as_deref() == Some(&app.device_udid) {
            continue;
        }
        let mut row = json!(app);
        // Paths and recipes stay local to the daemon.
        if let Some(fields) = row.as_object_mut() {
            fields.remove("recipe_json");
            fields.remove("ipa_storage_path");
        }
        row["effective_expiry"] = json!(app.expires_at());
        row["next_refresh"] = json!(ql_core::next_refresh(store, &app, &settings)?);
        row["cache_bytes"] = json!(ql_core::cached_bytes(&app));
        if store.install_pending(&app)? {
            row["status"] = json!("pending");
            row["last_error"] =
                json!("Check the installed version on your device before replacing the saved IPA.");
        }
        if !installed.iter().any(|i| {
            i.device_udid == app.device_udid
                && i.signed_bundle_id == app.signed_bundle_id
                && i.team_id.is_some()
        }) {
            installed.push(ql_core::from_managed(&app));
        }
        apps.push(row);
    }
    Ok(json!({"apps":apps,"installations":installed,"history":store.history()?}))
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
