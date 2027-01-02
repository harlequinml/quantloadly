//! Anisette provisioning, account login and two-factor challenge binding.
use super::*;
use crate::sign_in_guard as guard;
use ql_apple::errors::{
    after_password, is_identity_rejection, is_rate_limit, is_verification_refusal,
};

static ANISETTE_PROVISION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Two sign-ins at once would check the password twice and send two codes.
static SIGN_IN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct AnisetteContext {
    provider: RemoteV3AnisetteProvider,
    /// Servers that may be asked with the saved identity.
    servers: Vec<String>,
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
        let mut servers = settings.effective_anisette_servers();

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
            servers = vec![server.clone()];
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
                guard::record_new_identity(store, Utc::now())?;
                provider
                    .provision_state(&base_url, &client_info, &start_url, &finish_url, &mut state)
                    .await?;
                store.set_setting("anisette_v3_state", &state)?;
            }
        }

        Ok(Self {
            provider,
            servers,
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
        registrations: &mut usize,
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
            guard::record_new_identity(store, Utc::now())?;
            *registrations += 1;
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
            servers: vec![server.to_owned()],
            base_url: server.to_owned(),
            client_info,
            gs,
            state,
        })
    }

    /// Fetches headers for the saved machine identity. An identity belongs to the server that
    /// made it or to a group of servers that share their software, so another one may know it.
    ///
    /// This never registers a new identity. The saved sign-ins are tied to this one, and a new
    /// one would be another unknown Mac on the account.
    async fn fresh_headers(&self) -> Result<AnisetteHeaders, QlError> {
        let mut unanswered = None;
        let others = self.servers.iter().filter(|url| **url != self.base_url);
        for server in std::iter::once(&self.base_url).chain(others) {
            match self
                .provider
                .fetch_headers(server, &self.client_info, &self.state, None)
                .await
            {
                Ok(headers) => return Ok(headers),
                Err(error) if is_unknown_identity(&error) => {}
                Err(error) => unanswered = unanswered.or(Some(error)),
            }
        }
        Err(unanswered.unwrap_or_else(|| {
            QlError::new(
                ErrorCode::AppleSessionExpired,
                "No Anisette server knows this Mac's device identity any more. Sign in again.",
                false,
            )
        }))
    }
}

/// Whether the Anisette server cannot use a machine identity, for example another server's.
fn is_unknown_identity(error: &QlError) -> bool {
    error.raw_code.as_deref() == Some("-45061")
}

/// Fetches (and provisions if needed) fresh Remote Anisette v3 headers using persisted state.
pub async fn obtain_anisette_headers(
    store: &StateStore,
    settings: &AppSettings,
) -> Result<(AnisetteHeaders, GrandSlamClient), QlError> {
    let ctx = AnisetteContext::connect(store, settings).await?;
    let headers = ctx.fresh_headers().await?;
    Ok((headers, ctx.gs))
}

async fn sign_in_teams(
    ctx: &AnisetteContext,
    dev: &DeveloperClient,
) -> Result<(AnisetteHeaders, Vec<DeveloperTeam>), QlError> {
    let anisette = ctx.fresh_headers().await?;
    let mut headers = HeaderMap::new();
    anisette.insert_into_headers(&mut headers)?;
    let teams = dev.list_teams(&headers).await?;
    Ok((anisette, teams))
}

async fn finalize_authenticated_session_with_ctx(
    store: &StateStore,
    ctx: &AnisetteContext,
    session: AuthenticatedSession,
) -> Result<AccountRecord, QlError> {
    let dev = DeveloperClient::new(session.clone())?;
    let mut waits = [1, 3].into_iter();
    let (anisette, teams) = loop {
        match sign_in_teams(ctx, &dev).await {
            Ok(found) => break found,
            // Losing the finished sign-in over a passing fault would cost another one.
            Err(error) if error.retryable => {
                let Some(seconds) = waits.next() else {
                    return Err(error);
                };
                tracing::warn!(%error, "could not read the teams after sign-in; asking again");
                tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            }
            Err(error) => return Err(error),
        }
    };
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
    let ctx = AnisetteContext::connect(store, settings).await?;
    finalize_authenticated_session_with_ctx(store, &ctx, session).await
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

/// The server of the last sign-in that reached Apple.
const LAST_SERVER: &str = "anisette_last_server";

/// Starts with the server that made the saved identity. Another one may be slow or not know it.
pub(super) fn last_server_first(mut servers: Vec<String>, last: Option<&str>) -> Vec<String> {
    servers.sort_by_key(|server| Some(server.as_str()) != last);
    servers
}

/// New identities that one sign-in may present to Apple. Identities registered with the serial
/// number are rarely refused, so more refusals point to another cause.
const NEW_IDENTITIES_PER_SIGN_IN: usize = 2;

/// New identities that one sign-in may start to register. Without this limit, a fault of Apple's
/// registration would use up the whole day's identities at once.
const REGISTRATIONS_PER_SIGN_IN: usize = 3;

/// Order of sign-in attempts. Each server gets one, until an attempt succeeds or fails for a
/// reason that another server cannot change. The first attempts may use the saved machine
/// identity. When Apple refuses it or no server knows it, the servers that have not failed get
/// an attempt with a new identity each, within the limit.
///
/// Every attempt ends before Apple sees proof of the password, except the last.
pub(super) struct ServerSearch {
    servers: std::collections::VecDeque<String>,
    /// Servers that answered but do not know the saved identity.
    without_saved: std::collections::VecDeque<String>,
    reuse_saved: bool,
    deadline: tokio::time::Instant,
    refused: usize,
    new_refused: usize,
    /// New identities that the attempts have started to register.
    pub(super) registrations: usize,
    failure: Option<QlError>,
}

impl ServerSearch {
    pub(super) fn new(servers: Vec<String>, has_saved: bool, limit: std::time::Duration) -> Self {
        Self {
            servers: servers.into(),
            without_saved: std::collections::VecDeque::new(),
            reuse_saved: has_saved,
            deadline: tokio::time::Instant::now() + limit,
            refused: 0,
            new_refused: 0,
            registrations: 0,
            failure: None,
        }
    }

    /// The server to ask next and whether it may use the saved identity.
    pub(super) fn next(&self) -> Option<(String, bool)> {
        if self.failure.is_some() && tokio::time::Instant::now() >= self.deadline
            || self.new_refused >= NEW_IDENTITIES_PER_SIGN_IN
            || self.registrations >= REGISTRATIONS_PER_SIGN_IN
        {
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
            self.use_new_identity();
        } else {
            let asked = self.servers.pop_front();
            if self.reuse_saved && is_unknown_identity(&error) {
                self.without_saved.extend(asked);
            }
            if refused {
                self.new_refused += 1;
            }
            if self.servers.is_empty() && self.reuse_saved {
                self.use_new_identity();
            }
        }
        // A refusal by Apple says more than a server that did not answer.
        if refused || self.refused == 0 {
            self.failure = Some(error);
        }
        Ok(())
    }

    fn use_new_identity(&mut self) {
        self.reuse_saved = false;
        self.servers.append(&mut self.without_saved);
    }

    pub(super) fn into_error(self) -> QlError {
        match self.failure {
            Some(error) if self.refused > 0 => QlError {
                message: format!(
                    "{} Device identities refused: {}. Wait a few hours before you sign in again.",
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
    (apple_id, password): (&str, &SecretString),
    delivery: TwoFactorMethod,
    (counted, registrations): (&mut bool, &mut usize),
) -> Result<LoginOutcome, QlError> {
    let context =
        AnisetteContext::connect_for_sign_in(store, settings, server, reuse_saved, registrations)
            .await?;
    let anisette = context
        .provider
        .fetch_headers(
            &context.base_url,
            &context.client_info,
            &context.state,
            None,
        )
        .await?;
    let cpd = anisette.to_cpd();
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    if !std::mem::replace(counted, true) {
        guard::record_attempt(store, apple_id, Utc::now())?;
    }
    let mut result = context
        .gs
        .login_srp(apple_id, password, &cpd, Some(delivery))
        .await;
    if let Ok(LoginOutcome::NeedsTwoFactor(pending)) = &mut result {
        // The login used up its one-time password. If the server does not give another one,
        // repeating the login elsewhere would cost more than trying with the same.
        if let Ok(fresh) = context
            .provider
            .fetch_headers(
                &context.base_url,
                &context.client_info,
                &context.state,
                None,
            )
            .await
        {
            fresh.insert_into_headers(&mut hdrs)?;
        }
        let allowed = if pending.method == TwoFactorMethod::Sms {
            guard::record_code_request(store, apple_id, Utc::now())
        } else {
            Ok(())
        };
        let delivered = match allowed {
            Ok(()) => context.gs.deliver_first_code(pending, &hdrs).await,
            // The account takes only SMS. The password has been checked, and the last code may
            // still work.
            Err(error) if error.code == ErrorCode::AppleSignInPaused => {
                pending.sms_error = Some(too_many_code_requests(error));
                Ok(())
            }
            Err(error) => Err(error),
        };
        if let Err(error) = delivered {
            result = Err(after_password(error));
        }
    }
    // Later requests, including the 2FA code, must come from the same machine. So must the next
    // sign-in: every new machine makes the account look more suspicious to Apple.
    if !matches!(&result, Err(error) if is_identity_rejection(error)) {
        store.set_setting("anisette_v3_state", &context.state)?;
        store.set_setting(LAST_SERVER, &server)?;
    }
    let mut outcome = result?;
    if let LoginOutcome::NeedsTwoFactor(pending) = &mut outcome {
        pending.anisette_binding = Some((context.base_url, context.state.device_id.clone()));
    }
    Ok(outcome)
}

/// Starts Apple ID login via GrandSlam SRP-6a.
///
/// The saved machine identity is used first and replaced only when Apple refuses it or no server
/// knows it. Apple checks the password at most once per call, and the sign-in guard limits how
/// often that happens.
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
    let Ok(_running) = SIGN_IN_LOCK.try_lock() else {
        return Err(sign_in_running());
    };
    let Some(_other_processes) = store.try_sign_in_guard()? else {
        return Err(sign_in_running());
    };
    guard::check(store, apple_id, prefer_sms, Utc::now())?;
    let delivery = if prefer_sms {
        TwoFactorMethod::Sms
    } else {
        TwoFactorMethod::TrustedDevice
    };
    let has_saved = store
        .get_setting::<AnisetteV3State>("anisette_v3_state")?
        .is_some_and(|state| state.is_provisioned());
    let last = store.get_setting::<String>(LAST_SERVER).unwrap_or_default();
    let mut search = ServerSearch::new(
        last_server_first(settings.effective_anisette_servers(), last.as_deref()),
        has_saved,
        SIGN_IN_SEARCH_LIMIT,
    );
    let mut counted = false;
    while let Some((server, reuse_saved)) = search.next() {
        let route = (server.as_str(), reuse_saved);
        let credentials = (apple_id, password);
        let requests = (&mut counted, &mut search.registrations);
        let result = sign_in_through(store, settings, route, credentials, delivery, requests).await;
        match result {
            Ok(outcome) => {
                if matches!(outcome, LoginOutcome::Authenticated(_)) {
                    guard::record_success(store, apple_id, Utc::now());
                }
                return Ok(outcome);
            }
            Err(error) => {
                tracing::warn!(%server, %error, "sign-in through this Anisette server failed");
                if let Err(error) = search.record(error) {
                    return Err(refused_sign_in(store, apple_id, error));
                }
            }
        }
    }
    Err(search.into_error())
}

/// Records a refusal. After the second in a row without a code from Apple, the saved identity may
/// be the cause. It is dropped if no account depends on it, so that the next sign-in, a day
/// later, starts with a new one.
fn refused_sign_in(store: &StateStore, apple_id: &str, error: QlError) -> QlError {
    let now = Utc::now();
    let unverified = is_verification_refusal(&error) || is_identity_rejection(&error);
    let error = guard::record_refusal(store, apple_id, error, now);
    if unverified
        && guard::refused_repeatedly(store, apple_id, now).unwrap_or(false)
        && store
            .list_accounts()
            .is_ok_and(|accounts| accounts.is_empty())
        && let Err(failure) = store.delete_setting("anisette_v3_state")
    {
        tracing::warn!(error = %failure, "could not drop the refused device identity");
    }
    error
}

/// Describes a refusal while a code is asked for or checked. If it starts a pause, nothing more
/// may be sent for this sign-in either.
fn refused_verification(store: &StateStore, apple_id: &str, error: QlError) -> QlError {
    let error = refused_sign_in(store, apple_id, error);
    match guard::check(store, apple_id, false, Utc::now()) {
        Err(pause)
            if pause.code == ErrorCode::AppleSignInPaused
                && guard::starts_pause(&error)
                && !matches!(
                    error.code,
                    ErrorCode::AppleAccountLocked | ErrorCode::AppleInvalidCredentials
                )
                && !is_verification_refusal(&error) =>
        {
            QlError {
                message: error.message,
                ..pause
            }
        }
        _ => error,
    }
}

/// Describes a fault after Apple accepted the code. The code cannot be used again, so the sign-in
/// has to start anew; this also counts each check of the password.
pub(super) fn after_accepted_code(error: QlError) -> QlError {
    if matches!(
        error.code,
        ErrorCode::AppleSessionExpired
            | ErrorCode::AppleSignInPaused
            | ErrorCode::AppleAccountLocked
            | ErrorCode::AppleInvalidCredentials
    ) || is_verification_refusal(&error)
    {
        return error;
    }
    QlError {
        code: ErrorCode::AppleSessionExpired,
        message: format!(
            "Apple accepted the code, but the sign-in did not finish: {} Sign in again in a few minutes.",
            error.message
        ),
        retryable: false,
        ..error
    }
}

/// The limit on code requests, in a form that leaves the sign-in open.
fn too_many_code_requests(pause: QlError) -> QlError {
    QlError::new(ErrorCode::AppleSmsUnavailable, pause.message, false)
}

fn sign_in_running() -> QlError {
    QlError::new(
        ErrorCode::AppleSignInPaused,
        "Another sign-in is still running.",
        false,
    )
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
            if is_unknown_identity(&error) {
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
    // The sign-in stays open: a code that has arrived or one from an Apple device still works.
    guard::record_code_request(store, &pending.apple_id, Utc::now()).map_err(|error| {
        if error.code == ErrorCode::AppleSignInPaused {
            too_many_code_requests(error)
        } else {
            error
        }
    })?;
    context
        .gs
        .request_sms_2fa_code(pending, phone_id, &hdrs)
        .await
        .map_err(|error| refused_verification(store, &pending.apple_id, error))
}

/// Submits a 6-digit 2FA code for a pending login and completes authentication.
pub async fn complete_apple_2fa(
    store: &StateStore,
    settings: &AppSettings,
    pending: &mut PendingTwoFactor,
    code: &str,
) -> Result<AccountRecord, QlError> {
    let apple_id = pending.apple_id.clone();
    let _running = SIGN_IN_LOCK.lock().await;
    let Some(_other_processes) = store.try_sign_in_guard()? else {
        // The code is still good: this must not end the challenge.
        return Err(QlError {
            code: ErrorCode::AppleTwoFactorFailed,
            retryable: true,
            ..sign_in_running()
        });
    };
    let ctx = AnisetteContext::connect_with_binding(store, settings, Some(&*pending)).await?;
    let anisette = bound_2fa_headers(&ctx).await?;
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    let checked = match pending.method {
        TwoFactorMethod::TrustedDevice => {
            ctx.gs.validate_trusted_2fa_code(pending, code, &hdrs).await
        }
        TwoFactorMethod::Sms => ctx.gs.validate_sms_2fa_code(pending, code, &hdrs).await,
    };
    if let Err(error) = checked {
        let wrong_code = error.code == ErrorCode::AppleTwoFactorFailed
            && !error.retryable
            && !is_rate_limit(&error);
        return Err(if wrong_code {
            guard::record_wrong_code(store, &apple_id, Utc::now()).unwrap_or(error)
        } else {
            refused_verification(store, &apple_id, error)
        });
    }
    finish_accepted_2fa(store, pending, &ctx)
        .await
        .map_err(after_accepted_code)
}

/// Signs in again through the same machine identity, which Apple now trusts.
async fn finish_accepted_2fa(
    store: &StateStore,
    pending: &PendingTwoFactor,
    ctx: &AnisetteContext,
) -> Result<AccountRecord, QlError> {
    let apple_id = &pending.apple_id;
    let anisette = bound_2fa_headers(ctx).await?;
    let outcome = ctx
        .gs
        .login_srp(apple_id, &pending.password, &anisette.to_cpd(), None)
        .await
        .map_err(|error| refused_sign_in(store, apple_id, error))?;
    match outcome {
        LoginOutcome::Authenticated(sess) => {
            guard::record_success(store, apple_id, Utc::now());
            finalize_authenticated_session_with_ctx(store, ctx, sess).await
        }
        // More codes would not help, and each one costs another check of the password.
        LoginOutcome::NeedsTwoFactor(_) => Err(guard::pause_after_failed_verification(
            store,
            apple_id,
            "Apple accepted the code but asks for another one.",
            Utc::now(),
        )),
    }
}
