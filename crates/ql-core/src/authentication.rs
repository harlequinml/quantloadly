//! Anisette provisioning, account login and two-factor challenge binding.
use super::*;
use ql_apple::errors::is_identity_rejection;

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
            return Err(consent_required());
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

    /// Prepares a sign-in through one server with the saved machine identity, if it was
    /// provisioned under the current client identity, or with a new one.
    async fn connect_for_sign_in(
        store: &StateStore,
        settings: &AppSettings,
        server: &str,
        reuse_saved: bool,
    ) -> Result<Self, QlError> {
        let provider = RemoteV3AnisetteProvider::new_with_options(
            vec![server.to_owned()],
            settings.has_remote_consent(),
            settings.allow_custom_local_anisette,
        )?;
        let client_info = provider.check_server_health(server).await?;
        let gs = GrandSlamClient::connect(
            client_info.client_info.clone(),
            client_info.user_agent.clone(),
        )
        .await?;
        let saved = store
            .get_setting::<AnisetteV3State>("anisette_v3_state")?
            .filter(|state| reuse_saved && state.is_provisioned_as(&client_info));
        let state = if let Some(state) = saved {
            state
        } else {
            let mut state = AnisetteV3State::generate();
            let start_url = gs.url("midStartProvisioning")?;
            let finish_url = gs.url("midFinishProvisioning")?;
            tokio::time::timeout(
                SIGN_IN_PROVISIONING_LIMIT,
                provider.provision_state(server, &client_info, &start_url, &finish_url, &mut state),
            )
            .await
            .map_err(|_| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    "Anisette provisioning timed out",
                    true,
                )
            })??;
            state
        };
        Ok(Self {
            provider,
            base_url: server.to_owned(),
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

/// Time after which sign-in stops trying further servers, so that the reply still arrives
/// within the three minutes the app waits for it.
const SIGN_IN_SEARCH_LIMIT: std::time::Duration = std::time::Duration::from_secs(75);

/// Provisioning normally takes a few seconds. A server that accepts the connection and then
/// stays silent must not use up the time for the others.
const SIGN_IN_PROVISIONING_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Whether another Anisette server or a new machine identity can help. Password, account and
/// Apple service errors end the sign-in at once.
fn another_server_may_help(error: &QlError) -> bool {
    error.code == ErrorCode::EnvAnisetteUnavailable
        || (error.retryable && is_identity_rejection(error))
}

/// Order of sign-in attempts. Each server gets one, until an attempt succeeds or fails for a
/// reason that another server cannot change. The first attempts may use the saved machine
/// identity. A refusal ends that, and the same server then gets one attempt with a new identity:
/// it may be the only one.
pub(super) struct ServerSearch {
    servers: std::collections::VecDeque<String>,
    reuse_saved: bool,
    deadline: tokio::time::Instant,
    refused: usize,
    failure: Option<QlError>,
}

impl ServerSearch {
    pub(super) fn new(servers: Vec<String>, has_saved: bool, limit: std::time::Duration) -> Self {
        Self {
            servers: servers.into(),
            reuse_saved: has_saved,
            deadline: tokio::time::Instant::now() + limit,
            refused: 0,
            failure: None,
        }
    }

    /// The server to ask next and whether it may use the saved identity.
    pub(super) fn next(&self) -> Option<(String, bool)> {
        if self.failure.is_some() && tokio::time::Instant::now() >= self.deadline {
            return None;
        }
        Some((self.servers.front()?.clone(), self.reuse_saved))
    }

    /// Records a failed attempt. Returns the error if it ends the sign-in.
    pub(super) fn record(&mut self, error: QlError) -> Result<(), QlError> {
        if !another_server_may_help(&error) {
            return Err(error);
        }
        let refused = is_identity_rejection(&error);
        if refused {
            self.refused += 1;
        }
        if refused && self.reuse_saved {
            self.reuse_saved = false;
        } else {
            self.servers.pop_front();
        }
        // A refusal by Apple says more than a server that did not answer.
        if refused || self.refused == 0 {
            self.failure = Some(error);
        }
        Ok(())
    }

    pub(super) fn into_error(self) -> QlError {
        match self.failure {
            Some(error) if self.refused > 0 => QlError {
                message: format!(
                    "{} Device identities refused: {}. Sign in again to register a new one.",
                    error.message, self.refused
                ),
                ..error
            },
            Some(error) => error,
            None => QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                "no remote Anisette servers configured",
                false,
            ),
        }
    }
}

async fn sign_in_through(
    store: &StateStore,
    settings: &AppSettings,
    (server, reuse_saved): (&str, bool),
    apple_id: &str,
    password: &SecretString,
    delivery: TwoFactorMethod,
) -> Result<LoginOutcome, QlError> {
    let mut context =
        AnisetteContext::connect_for_sign_in(store, settings, server, reuse_saved).await?;
    let anisette = context.fresh_headers(store).await?;
    let cpd = anisette.to_cpd();
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    let result = context
        .gs
        .login_srp(apple_id, password, &cpd, &hdrs, Some(delivery))
        .await;
    if !result.as_ref().is_err_and(is_identity_rejection) {
        // Later requests, including the 2FA code, must come from the same machine.
        store.set_setting("anisette_v3_state", &context.state)?;
    }
    let mut outcome = result?;
    if let LoginOutcome::NeedsTwoFactor(pending) = &mut outcome {
        pending.anisette_binding = Some((context.base_url, context.state.device_id.clone()));
    }
    Ok(outcome)
}

/// Starts Apple ID login via GrandSlam SRP-6a.
///
/// Apple refuses many machine identities from public servers. The saved identity is used first
/// and replaced only when it no longer fits; each configured server then gets one attempt.
pub async fn start_apple_login(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
    password: &SecretString,
    prefer_sms: bool,
) -> Result<LoginOutcome, QlError> {
    if !settings.has_remote_consent() {
        return Err(consent_required());
    }
    let delivery = if prefer_sms {
        TwoFactorMethod::Sms
    } else {
        TwoFactorMethod::TrustedDevice
    };
    let has_saved = store
        .get_setting::<AnisetteV3State>("anisette_v3_state")?
        .is_some_and(|state| state.is_provisioned());
    let mut search = ServerSearch::new(
        settings.effective_anisette_servers(),
        has_saved,
        SIGN_IN_SEARCH_LIMIT,
    );
    while let Some((server, reuse_saved)) = search.next() {
        let route = (server.as_str(), reuse_saved);
        match sign_in_through(store, settings, route, apple_id, password, delivery).await {
            Ok(outcome) => return Ok(outcome),
            Err(error) => {
                tracing::warn!(%server, %error, "sign-in through this Anisette server failed");
                search.record(error)?;
            }
        }
    }
    Err(search.into_error())
}

fn consent_required() -> QlError {
    QlError::new(
        ErrorCode::RemoteAnisetteConsentRequired,
        "Allow Remote Anisette before contacting a provider. Review the provider and data sharing in Settings.",
        false,
    )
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
