//! `accounts.*` methods.
use super::dispatch::{
    APPLE, Answer, INVALID_PARAMS, OrRefuse, Refusal, flag, ok, required_text, settings, text,
    with_store,
};
use super::*;
use ql_apple::gsa::{LoginOutcome, PendingTwoFactor};

fn apple_id(params: &Value) -> Result<&str, Refusal> {
    text(params, "apple_id").ok_or_else(|| Refusal::invalid("missing Apple ID"))
}

pub(super) async fn list(state: &ServerState) -> Answer {
    let accounts = with_store(state, |store| store.list_accounts()).await?;
    Ok(json!({ "accounts": accounts }))
}

pub(super) async fn add(params: Value, state: &ServerState) -> Answer {
    let account: ql_store::AccountRecord = serde_json::from_value(params)
        .map_err(|e| Refusal::invalid(format!("invalid account record: {e}")))?;
    with_store(state, move |store| store.upsert_account(&account)).await?;
    Ok(ok())
}

/// Signs out of an account or removes it, which `forget` decides.
pub(super) async fn remove(
    params: &Value,
    state: &ServerState,
    forget: fn(&ql_store::StateStore, &str) -> Result<(), QlError>,
) -> Answer {
    let apple_id = required_text(params, "apple_id")?;
    state.pending_2fa.remove_account(apple_id).await;
    let apple_id = apple_id.to_owned();
    with_store(state, move |store| forget(store, &apple_id)).await?;
    Ok(ok())
}

pub(super) async fn teams(params: &Value, state: &ServerState) -> Answer {
    let apple_id = apple_id(params)?;
    let settings = settings(state).await?;
    let teams = ql_core::list_developer_teams(&state.store, &settings, apple_id)
        .await
        .or_refuse(APPLE)?;
    Ok(json!({ "teams": teams }))
}

pub(super) async fn certificates(params: &Value, state: &ServerState) -> Answer {
    let apple_id = apple_id(params)?;
    let team_id = text(params, "team_id");
    let settings = settings(state).await?;
    let certificates =
        ql_core::list_account_certificates(&state.store, &settings, apple_id, team_id)
            .await
            .or_refuse(APPLE)?;
    Ok(json!({ "certificates": certificates }))
}

pub(super) async fn revoke_certificate(params: &Value, state: &ServerState) -> Answer {
    if flag(params, "confirmed") != Some(true) {
        return Err(Refusal::invalid(
            "Certificate revocation requires explicit confirmation",
        ));
    }
    let (Some(apple_id), Some(serial_number)) =
        (text(params, "apple_id"), text(params, "serial_number"))
    else {
        return Err(Refusal::invalid(
            "missing required params: apple_id, serial_number",
        ));
    };
    let team_id = text(params, "team_id");
    let settings = settings(state).await?;
    ql_core::revoke_account_certificate(&state.store, &settings, apple_id, team_id, serial_number)
        .await
        .or_refuse(APPLE)?;
    Ok(ok())
}

fn signed_in(account: &ql_store::AccountRecord) -> Value {
    json!({ "status": "authenticated", "account": account })
}

pub(super) async fn login(params: &Value, state: &ServerState) -> Answer {
    let (Some(apple_id), Some(password)) = (text(params, "apple_id"), text(params, "password"))
    else {
        return Err(Refusal::invalid(
            "missing required params: apple_id, password",
        ));
    };
    let prefer_sms = flag(params, "prefer_sms").unwrap_or(false);
    let settings = settings(state).await?;
    let password = ql_types::SecretString::new(password.to_owned());
    let outcome =
        ql_core::start_apple_login(&state.store, &settings, apple_id, &password, prefer_sms)
            .await
            .or_refuse(APPLE)?;
    match outcome {
        LoginOutcome::Authenticated(session) => {
            let account = ql_core::finalize_authenticated_session(&state.store, &settings, session)
                .await
                .or_refuse(APPLE)?;
            Ok(signed_in(&account))
        }
        LoginOutcome::NeedsTwoFactor(pending) => {
            let session_id = Uuid::new_v4().to_string();
            let response = two_factor::response(&session_id, &pending);
            if !state.pending_2fa.add(session_id, *pending).await {
                return Err(Refusal::new(
                    APPLE,
                    "Too many pending 2FA challenges",
                    ErrorCode::AppleTwoFactorFailed,
                ));
            }
            Ok(response)
        }
    }
}

/// Takes the challenge out of the waiting list. The token is cancelled when the user gives up.
async fn open_challenge(
    state: &ServerState,
    session_id: &str,
) -> Result<(PendingTwoFactor, CancellationToken), Refusal> {
    state.pending_2fa.start(session_id).await.ok_or_else(|| {
        Refusal::new(
            APPLE,
            "2FA session expired or not found; please sign in again",
            ErrorCode::AppleSessionExpired,
        )
    })
}

/// Ends the challenge, or keeps it for another try when the error allows one.
async fn close_challenge(
    state: &ServerState,
    session_id: &str,
    pending: PendingTwoFactor,
    error: &QlError,
) {
    if two_factor::ends_challenge(error) {
        state.pending_2fa.cancel(session_id).await;
    } else {
        state.pending_2fa.finish(session_id, Some(pending)).await;
    }
}

pub(super) async fn request_sms(params: &Value, state: &ServerState) -> Answer {
    let session_id = required_text(params, "session_id")?;
    let phone_id = params.get("phone_id").and_then(Value::as_u64);
    if let Some(wait) = state.pending_2fa.sms_wait(session_id).await {
        return Err(two_factor::sms_too_soon(wait)).or_refuse(APPLE);
    }
    let settings = settings(state).await?;
    let (mut pending, cancelled) = open_challenge(state, session_id).await?;
    let result = tokio::select! {
        biased;
        () = cancelled.cancelled() => Err(two_factor::expired()),
        result = ql_core::request_apple_sms_2fa(&state.store, &settings, &mut pending, phone_id) => result,
    };
    if let Err(error) = result {
        close_challenge(state, session_id, pending, &error).await;
        return Err(error).or_refuse(APPLE);
    }
    let response = two_factor::response(session_id, &pending);
    state.pending_2fa.finish_sms(session_id, pending).await;
    Ok(response)
}

pub(super) async fn submit_code(params: &Value, state: &ServerState) -> Answer {
    let (Some(session_id), Some(code)) = (text(params, "session_id"), text(params, "code")) else {
        return Err(Refusal::invalid(
            "missing required params: session_id, code",
        ));
    };
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Refusal::new(
            INVALID_PARAMS,
            "Enter a 6-digit verification code",
            ErrorCode::AppleTwoFactorFailed,
        ));
    }
    let settings = settings(state).await?;
    let (mut pending, cancelled) = open_challenge(state, session_id).await?;
    let result = tokio::select! {
        biased;
        () = cancelled.cancelled() => Err(two_factor::expired()),
        result = ql_core::complete_apple_2fa(&state.store, &settings, &mut pending, code) => result,
    };
    match result {
        Ok(account) => {
            state.pending_2fa.cancel(session_id).await;
            Ok(signed_in(&account))
        }
        Err(error) => {
            close_challenge(state, session_id, pending, &error).await;
            Err(error).or_refuse(APPLE)
        }
    }
}

pub(super) async fn cancel_two_factor(params: &Value, state: &ServerState) -> Answer {
    let session_id = required_text(params, "session_id")?;
    state.pending_2fa.cancel(session_id).await;
    Ok(ok())
}
