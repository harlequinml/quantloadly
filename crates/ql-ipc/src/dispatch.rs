//! Routes each JSON-RPC method to its handler.
use super::*;

/// JSON-RPC error codes, by the part that refused the request.
pub(super) const INVALID_PARAMS: i32 = -32602;
pub(super) const DEVICE: i32 = -32010;
pub(super) const PACKAGE: i32 = -32020;
pub(super) const STORE: i32 = -32030;
pub(super) const APPLE: i32 = -32040;
pub(super) const JOB: i32 = -32060;

/// A refused request.
pub(super) struct Refusal {
    rpc_code: i32,
    error: QlError,
}

/// What a handler returns. The router adds the request id.
pub(super) type Answer = Result<Value, Refusal>;

impl Refusal {
    pub(super) fn new(rpc_code: i32, message: impl Into<String>, code: ErrorCode) -> Self {
        Self {
            rpc_code,
            error: QlError::new(code, message, false),
        }
    }

    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message, ErrorCode::IpcProtocolError)
    }
}

/// Marks an error of the other crates with the code of the part it came from.
pub(super) trait OrRefuse<T> {
    fn or_refuse(self, rpc_code: i32) -> Result<T, Refusal>;
}

impl<T> OrRefuse<T> for Result<T, QlError> {
    fn or_refuse(self, rpc_code: i32) -> Result<T, Refusal> {
        self.map_err(|error| Refusal { rpc_code, error })
    }
}

pub(super) fn text<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

pub(super) fn flag(params: &Value, key: &str) -> Option<bool> {
    params.get(key).and_then(Value::as_bool)
}

pub(super) fn required_text<'a>(params: &'a Value, key: &str) -> Result<&'a str, Refusal> {
    text(params, key).ok_or_else(|| Refusal::invalid(format!("missing required param: {key}")))
}

pub(super) fn ok() -> Value {
    json!({ "ok": true })
}

pub(super) async fn settings(state: &ServerState) -> Result<ql_core::AppSettings, Refusal> {
    load_settings_async(&state.store).await.or_refuse(STORE)
}

/// Runs a database or vault operation away from the async reactor.
pub(super) async fn with_store<T: Send + 'static>(
    state: &ServerState,
    work: impl FnOnce(&ql_store::StateStore) -> Result<T, QlError> + Send + 'static,
) -> Result<T, Refusal> {
    let store = Arc::clone(&state.store);
    run_blocking(move || work(&store)).await.or_refuse(STORE)
}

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

    let params = req.params;
    let answer = match req.method.as_str() {
        "daemon.hello" => Ok(hello(&state)),
        "daemon.ping" => Ok(ping()),

        "devices.list" => Ok(devices::list().await),
        "devices.apps.list" => devices::list_apps(&params).await,
        "devices.pairing.export" => devices::export_pairing(&params).await,
        "devices.pairing.inject" => devices::inject_pairing(&params).await,
        "device.syslog.start" => devices::start_syslog(&params, &state, tx),
        "device.syslog.stop" => devices::stop_syslog(&params, &state),

        "accounts.list" => accounts::list(&state).await,
        "accounts.add" => accounts::add(params, &state).await,
        "accounts.remove" => accounts::remove(&params, &state, ql_core::remove_account).await,
        "accounts.signOut" => accounts::remove(&params, &state, ql_core::sign_out_account).await,
        "accounts.teams" => accounts::teams(&params, &state).await,
        "accounts.listCertificates" => accounts::certificates(&params, &state).await,
        "accounts.revokeCertificate" => accounts::revoke_certificate(&params, &state).await,
        "accounts.login" => accounts::login(&params, &state).await,
        "accounts.requestSms2fa" => accounts::request_sms(&params, &state).await,
        "accounts.submit2fa" => accounts::submit_code(&params, &state).await,
        "accounts.cancel2fa" => accounts::cancel_two_factor(&params, &state).await,

        "apps.list" => return list_apps(id, &state, &tx).await,
        "apps.setAutoRefresh" => set_auto_refresh(&params, &state).await,
        "apps.remove" => remove_app(&params, &state).await,
        "refresh.now" => return refresh::start(params, id, state, tx).await,

        "ipa.inspect" => inspect(&params).await,
        "job.start" => jobs::start(params, &state, tx).await,
        "job.status" => jobs::status(&params, &state).await,
        "job.cancel" => jobs::cancel(&params, &state),
        #[cfg(any(test, all(debug_assertions, feature = "test-rpc")))]
        "spike.streamDemo" => jobs::start_demo(&params, &state, tx),

        "settings.get" => preferences::get(&state).await,
        "settings.set" => preferences::set(params, &state).await,
        "profile.status" => preferences::protocol_profile(),
        "anisette.status" => preferences::anisette_status(&state).await,
        "anisette.checkServer" => preferences::check_anisette_server(&params, &state).await,
        "anisette.reset" => preferences::reset_anisette(&state).await,

        other => Err(Refusal::new(
            -32601,
            format!("method not found: {other}"),
            ErrorCode::IpcProtocolError,
        )),
    };
    Some(match answer {
        Ok(result) => ok_response(id, result),
        Err(Refusal { rpc_code, error }) => domain_error_response(id, rpc_code, error),
    })
}

fn hello(state: &ServerState) -> Value {
    json!({
        "protocol": PROTOCOL_VERSION,
        "version": state.daemon_version,
        "pid": std::process::id(),
        "transport": state.transport_label,
        "supports_job_status": true,
        "supports_anisette_server_lists": true,
        "supports_install_identity": true,
        "supports_sign_in_limits": true,
    })
}

fn ping() -> Value {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    json!({ "ok": true, "ts_ms": ts_ms })
}

/// Sends the already encoded inventory, so that a long list is not built twice.
async fn list_apps(
    id: Value,
    state: &ServerState,
    tx: &mpsc::Sender<String>,
) -> Option<RpcResponse> {
    let store = Arc::clone(&state.store);
    let response_id = id.clone();
    match run_blocking(move || refresh::inventory(&store, response_id)).await {
        Ok(encoded) => {
            let _ = tx.send(encoded).await;
            None
        }
        Err(error) => Some(domain_error_response(id, STORE, error)),
    }
}

async fn set_auto_refresh(params: &Value, state: &ServerState) -> Answer {
    let (Some(app_id), Some(enabled)) = (text(params, "id"), flag(params, "enabled")) else {
        return Err(Refusal::invalid("missing required params: id, enabled"));
    };
    let app_id = app_id.to_owned();
    with_store(state, move |store| {
        store.set_managed_app_auto_refresh(&app_id, enabled)
    })
    .await?;
    Ok(ok())
}

async fn remove_app(params: &Value, state: &ServerState) -> Answer {
    let app_id = required_text(params, "id")?.to_owned();
    with_store(state, move |store| {
        ql_core::remove_managed_app(store, &app_id)
    })
    .await?;
    Ok(ok())
}

async fn inspect(params: &Value) -> Answer {
    let path = PathBuf::from(required_text(params, "path")?);
    let ignore = flag(params, "ignore_preflight_errors").unwrap_or(false);
    let report = ql_core::inspect_ipa(path, ignore)
        .await
        .or_refuse(PACKAGE)?;
    Ok(json!(report))
}
