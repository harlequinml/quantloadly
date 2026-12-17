//! Anisette provisioning, account login and two-factor challenge binding.
use super::*;

static ANISETTE_PROVISION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct AnisetteContext {
    provider: RemoteV3AnisetteProvider,
    base_url: String,
    client_info: RemoteClientInfo,
    gs: GrandSlamClient,
    state: AnisetteV3State,
}

impl AnisetteContext {
    async fn connect(store: &StateStore, settings: &AppSettings) -> Result<Self, QlError> {
        Self::connect_with_binding(store, settings, None).await
    }

    async fn connect_with_binding(
        store: &StateStore,
        settings: &AppSettings,
        pending: Option<&PendingTwoFactor>,
    ) -> Result<Self, QlError> {
        if !settings.has_remote_consent() {
            return Err(QlError::new(
                ErrorCode::RemoteAnisetteConsentRequired,
                "Allow Remote Anisette before contacting a provider. Review the provider and data sharing in Settings.",
                false,
            ));
        }
        let servers = settings.effective_anisette_servers();

        let mut state: AnisetteV3State = store
            .get_setting("anisette_v3_state")?
            .unwrap_or_else(AnisetteV3State::generate);
        let provider = RemoteV3AnisetteProvider::new_with_options(
            servers.clone(),
            settings.has_remote_consent(),
            settings.allow_custom_local_anisette,
        )?;
        let (base_url, client_info) = if let Some(pending) = pending {
            let (server, device) = pending
                .anisette_binding
                .as_ref()
                .ok_or_else(changed_2fa_binding)?;
            if !servers.contains(server) || &state.device_id != device || !state.is_provisioned() {
                return Err(changed_2fa_binding());
            }
            let info = provider.check_server_health(server).await?;
            if info.client_info != pending.client_info || info.user_agent != pending.user_agent {
                return Err(changed_2fa_binding());
            }
            (server.clone(), info)
        } else {
            provider.pick_working_server().await?
        };
        let gs = GrandSlamClient::connect(
            client_info.client_info.clone(),
            client_info.user_agent.clone(),
        )
        .await?;

        if !state.is_provisioned() {
            let _guard = ANISETTE_PROVISION_LOCK.lock().await;
            if let Some(latest) = store.get_setting::<AnisetteV3State>("anisette_v3_state")?
                && latest.is_provisioned()
            {
                state = latest;
            }
            if !state.is_provisioned() {
                let start_url = gs.url("midStartProvisioning")?;
                let finish_url = gs.url("midFinishProvisioning")?;
                provider
                    .provision_state(&base_url, &client_info, &start_url, &finish_url, &mut state)
                    .await?;
                store.set_setting("anisette_v3_state", &state)?;
            }
        }

        Ok(Self {
            provider,
            base_url,
            client_info,
            gs,
            state,
        })
    }

    async fn fresh_headers(&mut self, store: &StateStore) -> Result<AnisetteHeaders, QlError> {
        match self
            .provider
            .fetch_headers(&self.base_url, &self.client_info, &self.state, None)
            .await
        {
            Ok(h) => Ok(h),
            Err(err) if err.raw_code.as_deref() == Some("-45061") => {
                let _guard = ANISETTE_PROVISION_LOCK.lock().await;
                if let Some(latest) = store.get_setting::<AnisetteV3State>("anisette_v3_state")?
                    && latest.is_provisioned()
                    && (latest.adi_pb != self.state.adi_pb
                        || latest.device_id != self.state.device_id)
                {
                    self.state = latest;
                } else {
                    let mut replacement = AnisetteV3State::generate();
                    let start_url = self.gs.url("midStartProvisioning")?;
                    let finish_url = self.gs.url("midFinishProvisioning")?;
                    self.provider
                        .provision_state(
                            &self.base_url,
                            &self.client_info,
                            &start_url,
                            &finish_url,
                            &mut replacement,
                        )
                        .await?;
                    store.set_setting("anisette_v3_state", &replacement)?;
                    self.state = replacement;
                }
                self.provider
                    .fetch_headers(&self.base_url, &self.client_info, &self.state, None)
                    .await
            }
            Err(err) => Err(err),
        }
    }
}

/// Fetches (and provisions if needed) fresh Remote Anisette v3 headers using persisted state.
pub async fn obtain_anisette_headers(
    store: &StateStore,
    settings: &AppSettings,
) -> Result<(AnisetteHeaders, GrandSlamClient), QlError> {
    let mut ctx = AnisetteContext::connect(store, settings).await?;
    let headers = ctx.fresh_headers(store).await?;
    Ok((headers, ctx.gs))
}

async fn finalize_authenticated_session_with_ctx(
    store: &StateStore,
    ctx: &mut AnisetteContext,
    session: AuthenticatedSession,
) -> Result<AccountRecord, QlError> {
    let anisette = ctx.fresh_headers(store).await?;
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;

    let dev = DeveloperClient::new(session.clone())?;
    let teams = dev.list_teams(&hdrs).await?;
    let team = teams.into_iter().next();

    let norm_apple_id = normalize_apple_id(&session.apple_id);
    let session_json = serde_json::to_string(&session).map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("serialize session: {e}"),
            false,
        )
    })?;
    let vault_account = format!("session:{norm_apple_id}");
    tokio::task::spawn_blocking(move || {
        let secrets = LocalVaultSecretStore::default_location()?;
        secrets.set_secret(
            KEYCHAIN_SERVICE,
            &vault_account,
            &SecretString::new(session_json),
        )
    })
    .await
    .map_err(join_err)??;

    let team_id = team.as_ref().map(|t| t.team_id.clone());
    let is_paid = team.as_ref().is_some_and(|t| t.is_paid);
    let previous = store
        .list_accounts()?
        .into_iter()
        .find(|account| account.apple_id == norm_apple_id);
    let (cached_app_ids_remaining, cached_at) =
        sign_in_app_id_quota(previous.as_ref(), team_id.as_deref(), is_paid, Utc::now());
    let acct = AccountRecord {
        apple_id: norm_apple_id,
        team_id,
        team_name: team.as_ref().map(|t| t.name.clone()),
        is_paid,
        anisette_origin: anisette.origin.as_str().to_owned(),
        cached_app_ids_remaining,
        cached_at,
    };
    store.upsert_account(&acct)?;
    store.resume_account_refresh(&acct.apple_id)?;
    Ok(acct)
}

/// Free teams may register 10 App IDs in a rolling seven-day window. Signing
/// in again must not forget a lower count Apple reported recently, or the app
/// would invite registrations that Apple then refuses.
pub(super) fn sign_in_app_id_quota(
    previous: Option<&AccountRecord>,
    team_id: Option<&str>,
    is_paid: bool,
    now: chrono::DateTime<Utc>,
) -> (Option<i64>, Option<chrono::DateTime<Utc>>) {
    const FREE_TEAM_APP_IDS: i64 = 10;
    if is_paid {
        return (None, Some(now));
    }
    match previous {
        Some(account)
            if account.team_id.as_deref() == team_id
                && account.cached_app_ids_remaining.is_some()
                && account
                    .cached_at
                    .is_some_and(|at| now - at < chrono::Duration::days(7)) =>
        {
            (account.cached_app_ids_remaining, account.cached_at)
        }
        _ => (Some(FREE_TEAM_APP_IDS), Some(now)),
    }
}

/// Persists an authenticated Apple session and updates `accounts` after team lookup.
pub async fn finalize_authenticated_session(
    store: &StateStore,
    settings: &AppSettings,
    session: AuthenticatedSession,
) -> Result<AccountRecord, QlError> {
    let mut ctx = AnisetteContext::connect(store, settings).await?;
    finalize_authenticated_session_with_ctx(store, &mut ctx, session).await
}

/// Starts Apple ID login via GrandSlam SRP-6a.
pub async fn start_apple_login(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
    password: &SecretString,
    prefer_sms: bool,
) -> Result<LoginOutcome, QlError> {
    let apple_id_owned = apple_id.to_owned();
    let mut context = AnisetteContext::connect(store, settings).await?;
    let anisette = context.fresh_headers(store).await?;
    let cpd = anisette.to_cpd();
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    let mut outcome = context
        .gs
        .login_srp(
            &apple_id_owned,
            password,
            &cpd,
            &hdrs,
            Some(if prefer_sms {
                TwoFactorMethod::Sms
            } else {
                TwoFactorMethod::TrustedDevice
            }),
        )
        .await?;
    if let LoginOutcome::NeedsTwoFactor(pending) = &mut outcome {
        pending.anisette_binding = Some((context.base_url, context.state.device_id.clone()));
    }
    Ok(outcome)
}

fn changed_2fa_binding() -> QlError {
    QlError::new(
        ErrorCode::AppleSessionExpired,
        "Anisette identity changed. Start sign-in again.",
        false,
    )
}

async fn bound_2fa_headers(context: &AnisetteContext) -> Result<AnisetteHeaders, QlError> {
    context
        .provider
        .fetch_headers(
            &context.base_url,
            &context.client_info,
            &context.state,
            None,
        )
        .await
        .map_err(|error| {
            if error.raw_code.as_deref() == Some("-45061") {
                changed_2fa_binding()
            } else {
                error
            }
        })
}

/// Requests an SMS (or voice) 2FA code for a pending login session.
pub async fn request_apple_sms_2fa(
    store: &StateStore,
    settings: &AppSettings,
    pending: &mut PendingTwoFactor,
    phone_id: Option<u64>,
) -> Result<(), QlError> {
    let context = AnisetteContext::connect_with_binding(store, settings, Some(pending)).await?;
    let anisette = bound_2fa_headers(&context).await?;
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    context
        .gs
        .request_sms_2fa_code(pending, phone_id, &hdrs)
        .await
}

/// Submits a 6-digit 2FA code for a pending login and completes authentication.
pub async fn complete_apple_2fa(
    store: &StateStore,
    settings: &AppSettings,
    pending: &mut PendingTwoFactor,
    code: &str,
) -> Result<AccountRecord, QlError> {
    let mut ctx = AnisetteContext::connect_with_binding(store, settings, Some(&*pending)).await?;
    let anisette = bound_2fa_headers(&ctx).await?;
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    match pending.method {
        TwoFactorMethod::TrustedDevice => {
            ctx.gs
                .validate_trusted_2fa_code(pending, code, &hdrs)
                .await?;
        }
        TwoFactorMethod::Sms => {
            ctx.gs.validate_sms_2fa_code(pending, code, &hdrs).await?;
        }
    }

    // Re-run SRP login on the same AnisetteContext now that the trusted session is verified
    let anisette2 = bound_2fa_headers(&ctx).await?;
    let cpd2 = anisette2.to_cpd();
    let mut hdrs2 = HeaderMap::new();
    anisette2.insert_into_headers(&mut hdrs2)?;
    match ctx
        .gs
        .login_srp(&pending.apple_id, &pending.password, &cpd2, &hdrs2, None)
        .await?
    {
        LoginOutcome::Authenticated(sess) => {
            finalize_authenticated_session_with_ctx(store, &mut ctx, sess).await
        }
        LoginOutcome::NeedsTwoFactor(_) => Err(QlError::new(
            ErrorCode::AppleTwoFactorFailed,
            "Apple still requires 2FA verification; check the code and try again",
            false,
        )),
    }
}
