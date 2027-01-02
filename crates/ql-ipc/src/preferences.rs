//! `settings.*`, `profile.*` and `anisette.*` methods.
use super::dispatch::{APPLE, Answer, OrRefuse, Refusal, STORE, ok, settings, text, with_store};
use super::*;
use ql_anisette::AnisetteMode::{Auto, Iloader, Jkcoxson, Sidestore};

pub(super) async fn get(state: &ServerState) -> Answer {
    let settings = settings(state).await?;
    let mut wire = json!(settings);
    wire["anisette_server_lists"] = json!({
        "auto": settings.anisette_servers(Auto),
        "sidestore": settings.anisette_servers(Sidestore),
        "jkcoxson": settings.anisette_servers(Jkcoxson),
        "iloader": settings.anisette_servers(Iloader),
    });
    Ok(wire)
}

pub(super) async fn set(params: Value, state: &ServerState) -> Answer {
    let settings: ql_core::AppSettings = serde_json::from_value(params)
        .map_err(|e| Refusal::invalid(format!("invalid settings: {e}")))?;
    with_store(state, move |store| {
        store.save_app_settings(&settings, settings.auto_refresh_enabled)
    })
    .await?;
    Ok(ok())
}

pub(super) fn protocol_profile() -> Answer {
    let profile = ql_apple::profile::ProtocolProfile::active().or_refuse(STORE)?;
    Ok(json!(profile))
}

pub(super) async fn anisette_status(state: &ServerState) -> Answer {
    let settings = settings(state).await?;
    Ok(json!(ql_anisette::AnisetteStatus {
        active_mode: settings.anisette_mode,
        active_provider: "Remote Anisette v3".to_owned(),
        origin: None,
        available: settings.has_remote_consent(),
        remote_consent_accepted: settings.has_remote_consent(),
    }))
}

pub(super) async fn check_anisette_server(params: &Value, state: &ServerState) -> Answer {
    let settings = settings(state).await?;
    let provider = ql_anisette::RemoteV3AnisetteProvider::new_with_options(
        settings.effective_anisette_servers(),
        settings.has_remote_consent(),
        settings.allow_custom_local_anisette,
    )
    .or_refuse(APPLE)?;
    let result = match text(params, "url") {
        Some(url) => provider
            .check_server_health(url)
            .await
            .map(|info| (url.to_owned(), info)),
        None => provider.pick_working_server().await,
    };
    let (url, info) = result.or_refuse(APPLE)?;
    Ok(json!({ "ok": true, "url": url, "client_info": info }))
}

pub(super) async fn reset_anisette(state: &ServerState) -> Answer {
    with_store(state, |store| store.delete_setting("anisette_v3_state")).await?;
    Ok(json!({ "ok": true, "reset_state": true }))
}
