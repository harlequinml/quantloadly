//! Core orchestration: settings, 6-stage sideload pipeline, and background auto-refresh scheduler.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use chrono::Utc;
use ql_anisette::{
    AnisetteHeaders, AnisetteMode, AnisetteV3State, DEFAULT_REMOTE_SERVERS, RemoteClientInfo,
    RemoteV3AnisetteProvider,
};
use ql_apple::developer::{DeveloperClient, DeveloperTeam, generate_development_key};
use ql_apple::gsa::{
    AuthenticatedSession, GrandSlamClient, LoginOutcome, PendingTwoFactor, TwoFactorMethod,
};
use ql_device::{DeviceService, InstallProgress, UploadChunk, local_mac};
use ql_ipa::archive::{StreamingIpaWriter, pack_ipa, unpack_ipa_safe};
use ql_ipa::{PatchRecipe, PreflightReport, analyze_app_bundle, apply_patch_recipe};
use ql_sign::{SigningIdentity, SigningMode, sign_app_bundle_inside_out};
use ql_store::{AccountRecord, LocalVaultSecretStore, ManagedAppRecord, SecretStore, StateStore};
use ql_types::{ErrorCode, QlError, SecretString};
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use sha2_v10::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod managed;
mod refresh;
use managed::{SavedRecipe, StagedInputs, cleanup_managed_files, pin_cached_inputs};
pub use managed::{remove_managed_app, sweep_managed_inputs};
pub use refresh::{AutoRefreshScheduler, refresh_due_apps};

const KEYCHAIN_SERVICE: &str = "com.quantloadly.app";

/// Removes login material and signing keys before deleting the local account record.
pub fn remove_account(store: &StateStore, apple_id: &str) -> Result<(), QlError> {
    remove_account_with_vault(
        store,
        &LocalVaultSecretStore::default_location()?,
        apple_id,
        true,
    )
}

/// Signs out while keeping the local private keys for existing Apple Development certificates.
pub fn sign_out_account(store: &StateStore, apple_id: &str) -> Result<(), QlError> {
    remove_account_with_vault(
        store,
        &LocalVaultSecretStore::default_location()?,
        apple_id,
        false,
    )
}

fn remove_account_with_vault(
    store: &StateStore,
    vault: &LocalVaultSecretStore,
    apple_id: &str,
    erase_signing_keys: bool,
) -> Result<(), QlError> {
    vault.delete_matching(KEYCHAIN_SERVICE, |account| {
        account
            .strip_prefix("session:")
            .or_else(|| account.strip_prefix("pw:"))
            .or_else(|| {
                if !erase_signing_keys {
                    return None;
                }
                account
                    .strip_prefix("devkey:")
                    .or_else(|| account.strip_prefix("imported-devkey:"))
                    .and_then(|key| key.split_once(':').map(|(id, _)| id))
            })
            .is_some_and(|id| id.eq_ignore_ascii_case(apple_id))
    })?;
    store.delete_account(apple_id)
}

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
        let servers = settings.anisette_servers(settings.anisette_mode);

        let mut state: AnisetteV3State = store
            .get_setting("anisette_v3_state")?
            .unwrap_or_else(AnisetteV3State::generate);
        let provider =
            RemoteV3AnisetteProvider::new(servers.clone(), settings.has_remote_consent())?;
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
            let start_url = gs.url("midStartProvisioning")?;
            let finish_url = gs.url("midFinishProvisioning")?;
            provider
                .provision_state(&base_url, &client_info, &start_url, &finish_url, &mut state)
                .await?;
            store.set_setting("anisette_v3_state", &state)?;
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

    let secrets = LocalVaultSecretStore::default_location()?;
    let session_json = serde_json::to_string(&session).map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("serialize session: {e}"),
            false,
        )
    })?;
    secrets.set_secret(
        KEYCHAIN_SERVICE,
        &format!("session:{}", session.apple_id),
        &SecretString::new(session_json),
    )?;

    let acct = AccountRecord {
        apple_id: session.apple_id.clone(),
        team_id: team.as_ref().map(|t| t.team_id.clone()),
        team_name: team.as_ref().map(|t| t.name.clone()),
        is_paid: team.as_ref().is_some_and(|t| t.is_paid),
        anisette_origin: "mac".to_owned(),
        cached_app_ids_remaining: if team.as_ref().is_some_and(|t| t.is_paid) {
            None
        } else {
            Some(10)
        },
        cached_at: Some(Utc::now()),
    };
    store.upsert_account(&acct)?;
    store.resume_account_refresh(&acct.apple_id)?;
    Ok(acct)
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

fn team_scoped_bundle_id(bundle_id: &str, team_id: &str) -> String {
    let suffix = format!(".{team_id}");
    if bundle_id.ends_with(&suffix) {
        bundle_id.to_owned()
    } else {
        format!("{bundle_id}{suffix}")
    }
}

fn prepare_apple_id_bundle(
    app_dir: &Path,
    team_id: &str,
    has_custom_bundle_id: bool,
) -> Result<PreflightReport, QlError> {
    let report = analyze_app_bundle(app_dir, true)?;
    if has_custom_bundle_id {
        return Ok(report);
    }

    let scoped = team_scoped_bundle_id(&report.bundle_id, team_id);
    if scoped == report.bundle_id {
        return Ok(report);
    }

    apply_patch_recipe(
        app_dir,
        &PatchRecipe {
            custom_bundle_id: Some(scoped),
            ..PatchRecipe::default()
        },
    )?;
    // The bundle ID patch also changes the extension IDs used to look up profiles.
    analyze_app_bundle(app_dir, true)
}

/// Starts Apple ID login via GrandSlam SRP-6a.
pub async fn start_apple_login(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
    password: &SecretString,
    _save_password: bool,
    prefer_sms: bool,
) -> Result<LoginOutcome, QlError> {
    let mut context = AnisetteContext::connect(store, settings).await?;
    let anisette = context.fresh_headers(store).await?;
    let cpd = anisette.to_cpd();
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;
    let mut outcome = context
        .gs
        .login_srp(
            apple_id,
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
        pending.anisette_binding = Some((context.base_url, context.state.device_id));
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
    pending: &PendingTwoFactor,
    code: &str,
) -> Result<AccountRecord, QlError> {
    let mut ctx = AnisetteContext::connect_with_binding(store, settings, Some(pending)).await?;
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

/// Persistent application settings (note: `signing_mode` intentionally resets on GUI restart).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub anisette_mode: AnisetteMode,
    pub remote_servers: Vec<String>,
    #[serde(default)]
    pub remote_consent_accepted: bool,
    #[serde(default)]
    pub remote_consent_revision: u8,
    pub dynamic_upload: bool,
    pub upload_chunk_mb: usize,
    #[serde(default = "default_refresh_window_hours")]
    pub refresh_window_hours: i64,
    #[serde(default)]
    pub refresh_interval_minutes: Option<i64>,
    pub auto_refresh_enabled: bool,
    pub privacy_mode: bool,
    pub ignore_preflight_errors: bool,
    #[serde(default = "default_true")]
    pub show_menu_bar_icon: bool,
}

impl AppSettings {
    pub fn anisette_servers(&self, mode: AnisetteMode) -> Vec<String> {
        match mode {
            AnisetteMode::Sidestore => vec![
                "https://new.ani.sidestore.io".to_owned(),
                "https://ani.sidestore.io".to_owned(),
            ],
            AnisetteMode::Jkcoxson => vec!["https://mac-ani.jkcoxson.com".to_owned()],
            AnisetteMode::Iloader => vec!["https://ani.iloader.app".to_owned()],
            AnisetteMode::Auto => {
                if self.remote_servers.is_empty() {
                    DEFAULT_REMOTE_SERVERS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect()
                } else {
                    self.remote_servers.clone()
                }
            }
        }
    }

    pub fn has_remote_consent(&self) -> bool {
        self.remote_consent_accepted && self.remote_consent_revision == remote_consent_revision()
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            anisette_mode: AnisetteMode::Auto,
            remote_servers: DEFAULT_REMOTE_SERVERS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            remote_consent_accepted: true,
            remote_consent_revision: remote_consent_revision(),
            dynamic_upload: true,
            upload_chunk_mb: 1,
            refresh_window_hours: default_refresh_window_hours(),
            refresh_interval_minutes: None,
            auto_refresh_enabled: true,
            privacy_mode: false,
            ignore_preflight_errors: false,
            show_menu_bar_icon: true,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_refresh_window_hours() -> i64 {
    120
}

fn remote_consent_revision() -> u8 {
    2
}

/// Request payload for `job.start`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRequest {
    pub ipa_path: PathBuf,
    pub target_udid: Option<String>,
    pub install_on_local_mac: bool,
    pub signing_mode: SigningMode,
    pub export_path: Option<PathBuf>,
    pub export_signed: bool,
    pub apple_id: Option<String>,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(skip)]
    pub refresh: Option<RefreshIdentity>,
    pub p12_path: Option<PathBuf>,
    pub p12_password: Option<String>,
    #[serde(default)]
    pub reuse_development_p12: bool,
    pub mobileprovision_path: Option<PathBuf>,
    pub custom_entitlements_path: Option<PathBuf>,
    pub recipe: PatchRecipe,
    pub auto_refresh: bool,
    pub ignore_preflight_errors: bool,
    #[serde(default = "default_true")]
    pub dynamic_upload: bool,
    pub upload_chunk_mb: usize,
}

#[derive(Debug, Clone)]
pub struct RefreshIdentity {
    app: ManagedAppRecord,
    revision: String,
    extensions: Option<BTreeMap<String, String>>,
    cached_inputs: bool,
    imported_key: Option<String>,
}

impl RefreshIdentity {
    fn validate_bundle(
        &self,
        signed_id: &str,
        extensions: &BTreeMap<String, String>,
    ) -> Result<(), QlError> {
        if self.app.signed_bundle_id != signed_id
            || self
                .extensions
                .as_ref()
                .is_some_and(|expected| expected != extensions)
        {
            return Err(QlError::new(
                ErrorCode::AppleSigningIdentityChanged,
                "The signed app or extension IDs changed. Auto-Refresh was stopped to protect the existing installation.",
                false,
            ));
        }
        Ok(())
    }

    fn check_current(&self, store: &StateStore) -> Result<(), QlError> {
        store.check_refresh_revision(&self.app.id, &self.revision)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SideloadOutcome {
    Installed,
    InstalledWithoutRefresh(QlError),
    Exported(PathBuf),
    Wrapped(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SigningPlan {
    Original,
    Unsigned,
    AdHoc,
    Pkcs12,
    AppleId,
}

impl JobRequest {
    fn signing_plan(&self) -> Result<SigningPlan, QlError> {
        use SigningMode::{AdHocSign, AppleIdSideload, ExportIpa, NormalInstall, Pkcs12};
        let plan = match self.signing_mode {
            NormalInstall => SigningPlan::Original,
            AdHocSign => SigningPlan::AdHoc,
            Pkcs12 => SigningPlan::Pkcs12,
            AppleIdSideload => SigningPlan::AppleId,
            ExportIpa if !self.export_signed => SigningPlan::Unsigned,
            ExportIpa if self.reuse_development_p12 => SigningPlan::AppleId,
            ExportIpa if self.p12_path.is_some() => SigningPlan::Pkcs12,
            ExportIpa if self.apple_id.is_some() => SigningPlan::AppleId,
            ExportIpa => SigningPlan::AdHoc,
        };
        let invalid = |message| QlError::new(ErrorCode::ConfigInvalid, message, false);
        if self.reuse_development_p12 && (plan != SigningPlan::AppleId || self.p12_path.is_none()) {
            return Err(invalid(
                "Importing a development key requires Apple ID signing and a .p12 file.",
            ));
        }
        if plan == SigningPlan::AppleId && self.apple_id.as_deref().is_none_or(str::is_empty) {
            return Err(invalid("Choose a signed-in Apple ID before starting."));
        }
        if plan == SigningPlan::Pkcs12
            && (self.p12_path.is_none()
                || (self.signing_mode != ExportIpa && self.mobileprovision_path.is_none()))
        {
            return Err(invalid(
                "Certificate installation requires a .p12 file and a provisioning profile.",
            ));
        }
        if self.signing_mode == ExportIpa && self.export_path.is_none() {
            return Err(invalid("Choose an export destination before starting."));
        }
        if self.signing_mode == NormalInstall && self.install_on_local_mac {
            return Err(invalid("Normal Install requires an iPhone or iPad."));
        }
        if self.signing_mode != ExportIpa
            && !self.install_on_local_mac
            && self.target_udid.is_none()
        {
            return Err(invalid("Choose a target device before starting."));
        }
        Ok(plan)
    }

    /// Validate the mode and required inputs before acknowledging a job.
    pub fn validate(&self) -> Result<(), QlError> {
        self.signing_plan().map(|_| ())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageProgress {
    pub stage: String,
    pub percent: u8,
    pub message: String,
    pub terminal: bool,
}

pub type StageCallback = Arc<dyn Fn(StageProgress) + Send + Sync>;

struct TempGuard(Vec<PathBuf>);

impl Drop for TempGuard {
    fn drop(&mut self) {
        for p in &self.0 {
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(p);
            } else if p.exists() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

/// Inspect an IPA in a private temporary directory without blocking the async reactor.
pub async fn inspect_ipa(path: PathBuf, ignore: bool) -> Result<PreflightReport, QlError> {
    tokio::task::spawn_blocking(move || ql_ipa::archive::inspect_ipa(&path, ignore))
        .await
        .map_err(join_err)?
}

fn join_err(e: tokio::task::JoinError) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("worker task failed: {e}"),
        false,
    )
}

fn sanitize_storage_key(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn persist_app_icon(bundle_id: &str, icon_base64: Option<&str>) {
    let Some(b64) = icon_base64 else { return };
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let Ok(bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64) else {
        return;
    };
    let dir = PathBuf::from(home).join("Library/Application Support/Quantloadly/icons");
    if std::fs::create_dir_all(&dir).is_ok() {
        let dest = dir.join(format!("{}.png", sanitize_storage_key(bundle_id)));
        let _ = std::fs::write(dest, bytes);
    }
}

fn is_macho_magic(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(
        u32::from_le_bytes(magic),
        0xfeed_facf | 0xfeed_face | 0xcefa_edfe | 0xcffa_edfe | 0xcafe_babe | 0xbeba_feca
    )
}

/// Splits files inside an unpacked `.app` bundle into `(static_assets, mutable_signing_files)`.
/// Static assets (images, `Assets.car`, `.nib`, `.lproj`, audio, fonts, etc.) are safe to upload
/// over AFC concurrently while Apple Auth & inside-out code signing are still running.
pub fn partition_bundle_files(app_dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), QlError> {
    let mut static_files = Vec::new();
    let mut mutable_files = Vec::new();

    for entry in walkdir::WalkDir::new(app_dir) {
        let entry = entry.map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("failed walking app bundle: {e}"),
                false,
            )
        })?;
        let path = entry.path();
        if entry.file_type().is_dir() {
            continue;
        }
        let rel = path
            .strip_prefix(app_dir)
            .map_err(|e| {
                QlError::new(
                    ErrorCode::Internal,
                    format!("strip_prefix error: {e}"),
                    false,
                )
            })?
            .to_path_buf();
        let rel_str = rel.to_string_lossy().replace('\\', "/");

        let is_mutable = rel_str == "Info.plist"
            || rel_str == "embedded.mobileprovision"
            || rel_str == "CodeResources"
            || rel_str.starts_with("_CodeSignature/")
            || rel_str.contains("/_CodeSignature/")
            || rel_str.ends_with("/CodeResources")
            || rel_str.starts_with("Frameworks/")
            || rel_str.starts_with("PlugIns/")
            || rel_str.starts_with("Watch/")
            || rel_str.starts_with("SC_Info/")
            || rel_str.contains(".framework/")
            || rel_str.contains(".appex/")
            || rel_str.contains(".app/")
            || rel_str.ends_with(".dylib")
            || rel_str.ends_with(".mobileprovision")
            || (entry.file_type().is_file() && is_macho_magic(path));

        if is_mutable {
            mutable_files.push(rel);
        } else {
            static_files.push(rel);
        }
    }

    Ok((static_files, mutable_files))
}

fn load_apple_session(
    secrets: &LocalVaultSecretStore,
    apple_id: &str,
) -> Result<AuthenticatedSession, QlError> {
    let sess_secret = secrets
        .get_secret(KEYCHAIN_SERVICE, &format!("session:{apple_id}"))?
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::AppleSessionExpired,
                format!(
                    "No active Apple ID session for {apple_id}. Please sign in with your Apple ID password & 2FA first."
                ),
                false,
            )
        })?;
    serde_json::from_str(sess_secret.expose()).map_err(|e| {
        QlError::new(
            ErrorCode::AppleSessionExpired,
            format!("Stored Apple session invalid ({e}); please sign in again."),
            false,
        )
    })
}

async fn developer_context(
    store: &StateStore,
    settings: &AppSettings,
    session: AuthenticatedSession,
) -> Result<(HeaderMap, DeveloperClient), QlError> {
    let (anisette, _) = obtain_anisette_headers(store, settings).await?;
    let mut headers = HeaderMap::new();
    anisette.insert_into_headers(&mut headers)?;
    Ok((headers, DeveloperClient::new(session)?))
}

pub async fn list_developer_teams(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
) -> Result<Vec<DeveloperTeam>, QlError> {
    let session = load_apple_session(&LocalVaultSecretStore::default_location()?, apple_id)?;
    let (headers, client) = developer_context(store, settings, session).await?;
    client.list_teams(&headers).await
}

fn select_team<'a>(
    teams: &'a [DeveloperTeam],
    preferred: Option<&str>,
) -> Result<&'a DeveloperTeam, QlError> {
    match (preferred, teams) {
        (Some(team_id), _) => teams.iter().find(|team| team.team_id == team_id)
            .ok_or_else(|| QlError::new(ErrorCode::AppleSigningIdentityChanged,
                "The Apple Developer team used for this app is unavailable. Check account access before retrying.", false)),
        (None, [team]) => Ok(team),
        (None, []) => Err(QlError::new(ErrorCode::AppleTeamSelectionRequired,
            "No Apple Developer team is available for this account.", false)),
        (None, _) => Err(QlError::new(ErrorCode::AppleTeamSelectionRequired,
            "Choose the Apple Developer team for this installation.", false)),
    }
}

fn extension_ids(report: &PreflightReport) -> BTreeMap<String, String> {
    report
        .plugins
        .iter()
        .map(|plugin| (plugin.relative_path.clone(), plugin.bundle_id.clone()))
        .collect()
}

fn imported_key_account(apple_id: &str, team_id: &str, fingerprint: &str) -> String {
    format!("imported-devkey:{apple_id}:{team_id}:{fingerprint}")
}

async fn signing_key_for_job(
    req: &JobRequest,
    secrets: &LocalVaultSecretStore,
    apple_id: &str,
    team_id: &str,
) -> Result<(SecretString, Option<String>), QlError> {
    if let Some(fingerprint) = req
        .refresh
        .as_ref()
        .and_then(|refresh| refresh.imported_key.as_ref())
    {
        let key = secrets.get_secret(KEYCHAIN_SERVICE, &imported_key_account(apple_id, team_id, fingerprint))?
            .ok_or_else(|| QlError::new(ErrorCode::AppleSigningIdentityChanged,
                "The original imported development key is unavailable. Reinstall with the same P12 key to resume Auto-Refresh.", false))?;
        return Ok((key, Some(fingerprint.clone())));
    }
    if req.reuse_development_p12
        && let Some(path) = req.p12_path.clone()
    {
        let password = SecretString::new(req.p12_password.clone().unwrap_or_default());
        let key = tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(path).map_err(|error| {
                QlError::new(
                    ErrorCode::ConfigInvalid,
                    format!("Failed reading .p12 certificate: {error}"),
                    false,
                )
            })?;
            ql_sign::development_key_from_p12(&bytes, &password)
        })
        .await
        .map_err(join_err)??;
        let fingerprint = format!("{:x}", Sha256::digest(key.expose().as_bytes()));
        return Ok((key, Some(fingerprint)));
    }
    let account = format!("devkey:{apple_id}:{team_id}");
    let key = if let Some(key) = secrets.get_secret(KEYCHAIN_SERVICE, &account)? {
        key
    } else {
        let candidate = tokio::task::spawn_blocking(generate_development_key)
            .await
            .map_err(join_err)??;
        secrets.get_or_insert_secret(KEYCHAIN_SERVICE, &account, candidate)?
    };
    Ok((key, None))
}

async fn authenticate_and_sign_apple_id(
    req: &JobRequest,
    app_dir: &Path,
    report: &ql_ipa::PreflightReport,
    custom_ent: Option<String>,
    store: &StateStore,
    on_progress: &StageCallback,
    cancel: &CancellationToken,
) -> Result<Option<ManagedAppRecord>, QlError> {
    let apple_id = req.apple_id.as_deref().ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleSessionExpired,
            "Please sign in with an Apple ID first (click + next to Apple ID).",
            false,
        )
    })?;
    let secrets = LocalVaultSecretStore::default_location()?;
    let session = load_apple_session(&secrets, apple_id)?;

    on_progress(StageProgress {
        stage: "authenticating".to_owned(),
        percent: 40,
        message: "Connecting to Apple Developer Services".to_owned(),
        terminal: false,
    });

    let settings: AppSettings = store.get_setting("app_settings")?.unwrap_or_default();
    let (hdrs, dev) = developer_context(store, &settings, session).await?;
    let teams = dev.list_teams(&hdrs).await?;
    let team = select_team(&teams, req.team_id.as_deref())?;
    let post_patch = prepare_apple_id_bundle(
        app_dir,
        &team.team_id,
        req.recipe.custom_bundle_id.is_some(),
    )?;
    let signed_bundle_id = post_patch.bundle_id.clone();
    let extensions = extension_ids(&post_patch);
    if let Some(refresh) = &req.refresh {
        refresh.validate_bundle(&signed_bundle_id, &extensions)?;
        refresh.check_current(store)?;
    }

    let install_target = if req.signing_mode == SigningMode::ExportIpa {
        None
    } else {
        req.target_udid.as_deref()
    };
    on_progress(StageProgress {
        stage: "authenticating".to_owned(),
        percent: 45,
        message: "Checking the Apple Development certificate".to_owned(),
        terminal: false,
    });
    let (signing_key, imported_key) =
        signing_key_for_job(req, &secrets, apple_id, &team.team_id).await?;
    let issued = dev
        .issue_development_certificate(&team.team_id, &signing_key, imported_key.is_none(), &hdrs)
        .await?;
    if req.reuse_development_p12
        && let Some(fingerprint) = &imported_key
    {
        secrets.set_secret(
            KEYCHAIN_SERVICE,
            &imported_key_account(apple_id, &team.team_id, fingerprint),
            &issued.private_key_pem,
        )?;
    }

    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }
    on_progress(StageProgress {
        stage: "provisioning".to_owned(),
        percent: 50,
        message: "Preparing App IDs and provisioning profiles".to_owned(),
        terminal: false,
    });
    if let Some(udid) = install_target {
        dev.ensure_device_registered(&team.team_id, "Quantloadly iOS Device", udid, &hdrs)
            .await?;
    }

    let main_prof = dev
        .ensure_app_id_and_profile(
            &team.team_id,
            &post_patch.display_name,
            &signed_bundle_id,
            &hdrs,
        )
        .await?;

    let mut remaining_app_ids = main_prof.remaining_app_ids;
    let mut plugin_profiles: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for plugin in &post_patch.plugins {
        if !plugin.bundle_id.is_empty() {
            let p_prof = dev
                .ensure_app_id_and_profile(&team.team_id, &plugin.name, &plugin.bundle_id, &hdrs)
                .await?;
            remaining_app_ids = p_prof.remaining_app_ids.or(remaining_app_ids);
            plugin_profiles.insert(plugin.relative_path.clone(), p_prof.encoded_profile);
        }
    }

    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    on_progress(StageProgress {
        stage: "signing".to_owned(),
        percent: 55,
        message: "Signing bundle inside-out".to_owned(),
        terminal: false,
    });

    let app_dir_sign = app_dir.to_path_buf();
    let cert_der = issued.cert_der;
    let private_key_pem = issued.private_key_pem;
    let main_prof_bytes = main_prof.encoded_profile;
    let target_udid = req.target_udid.clone();
    tokio::task::spawn_blocking(move || {
        let id = SigningIdentity::CertificateAndKey {
            cert_der: &cert_der,
            private_key_pem: &private_key_pem,
            mobileprovision: &main_prof_bytes,
            plugin_profiles: &plugin_profiles,
        };
        sign_app_bundle_inside_out(
            &app_dir_sign,
            &id,
            custom_ent.as_deref(),
            target_udid.as_deref(),
        )
    })
    .await
    .map_err(join_err)??;

    let _ = store.upsert_account(&AccountRecord {
        apple_id: apple_id.to_owned(),
        team_id: Some(team.team_id.clone()),
        team_name: Some(team.name.clone()),
        is_paid: team.is_paid,
        anisette_origin: "mac".to_owned(),
        cached_app_ids_remaining: remaining_app_ids,
        cached_at: Some(Utc::now()),
    });

    let local_udid = local_mac::local_mac_udid();
    if req.auto_refresh
        && !req.install_on_local_mac
        && let Some(udid) = install_target
        && local_udid.as_deref() != Some(udid)
    {
        let id = req.refresh.as_ref().map_or_else(
            || format!("{udid}:{signed_bundle_id}"),
            |refresh| refresh.app.id.clone(),
        );
        let saved = SavedRecipe {
            recipe: req.recipe.clone(),
            custom_entitlements_path: req.custom_entitlements_path.clone(),
            extension_ids: Some(extensions),
            cached_inputs: true,
            imported_key,
        };
        let recipe_json = serde_json::to_string(&saved).map_err(|error| {
            QlError::new(
                ErrorCode::Internal,
                format!("Save refresh recipe: {error}"),
                false,
            )
        })?;
        return Ok(Some(ManagedAppRecord {
            id,
            device_udid: udid.to_owned(),
            apple_id: apple_id.to_owned(),
            team_id: team.team_id.clone(),
            original_bundle_id: report.bundle_id.clone(),
            signed_bundle_id,
            app_name: post_patch.display_name,
            ipa_storage_path: req.ipa_path.display().to_string(),
            recipe_json,
            signing_mode: "apple_id_sideload".to_owned(),
            cert_expires_at: Some(issued.expires_at),
            profile_expires_at: main_prof.expiration_date,
            auto_refresh: true,
            last_refreshed_at: Some(Utc::now()),
            last_error: None,
            status: "active".to_owned(),
        }));
    }

    Ok(None)
}

/// Runs Apple ID auth & inside-out code signing concurrently with a single-file streaming `.ipa`
/// upload over AFC (`StreamingIpaWriter` -> `DeviceService::install_streaming_ipa`).
///
/// Returns `(pending_managed_app, installed_dynamically)`. When `installed_dynamically` is `false`,
/// the caller should fall back to standard `pack_ipa` + `install_signed_ipa`.
#[allow(clippy::too_many_arguments)]
async fn run_dynamic_apple_id_install(
    req: &JobRequest,
    udid: &str,
    app_dir: &Path,
    report: &ql_ipa::PreflightReport,
    custom_ent: Option<String>,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: &StageCallback,
    cancel: &CancellationToken,
) -> Result<(Option<ManagedAppRecord>, bool), QlError> {
    let app_folder_name = app_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("App.app")
        .to_owned();
    let chunk_size = req.upload_chunk_mb.clamp(1, 16) * 1024 * 1024;
    let (static_files, _) = partition_bundle_files(app_dir)?;
    let est_total_bytes = std::fs::metadata(&req.ipa_path)
        .map(|m| m.len())
        .unwrap_or(1)
        .max(1);
    let remote_ipa_name = format!("ql-dyn-{}.ipa", Uuid::new_v4());
    let stream_cancel = cancel.child_token();
    let (tx, rx) = tokio::sync::mpsc::channel::<UploadChunk>(4);

    let signing_done = Arc::new(AtomicBool::new(false));
    let last_pct = Arc::new(AtomicU8::new(0));
    let signing_done_cb = Arc::clone(&signing_done);
    let last_pct_cb = Arc::clone(&last_pct);
    let on_progress_cb = Arc::clone(on_progress);
    let installation_started = Arc::new(AtomicBool::new(false));
    let installation_started_cb = Arc::clone(&installation_started);
    let dev_cb: ql_device::ProgressCallback = Arc::new(move |p: InstallProgress| {
        if p.stage == "installing" {
            installation_started_cb.store(true, Ordering::Release);
        }
        if p.stage == "uploading" {
            last_pct_cb.store(p.percent, Ordering::Relaxed);
        }
        if !signing_done_cb.load(Ordering::Acquire) {
            return;
        }
        let mapped_pct = match p.stage.as_str() {
            "uploading" => 72 + ((u16::from(p.percent) * 16) / 100) as u8,
            "installing" => 89 + ((u16::from(p.percent) * 10) / 100) as u8,
            _ => p.percent,
        };
        on_progress_cb(StageProgress {
            stage: p.stage,
            percent: mapped_pct.min(99),
            message: p.message,
            terminal: false,
        });
    });

    let tx_zip = tx.clone();
    let stream_cancel_zip = stream_cancel.clone();
    let orig_ipa = req.ipa_path.clone();
    let app_dir_static = app_dir.to_path_buf();
    let mut static_task = tokio::task::spawn_blocking(move || {
        let mut writer = StreamingIpaWriter::new(app_folder_name, chunk_size, move |chunk| {
            if stream_cancel_zip.is_cancelled() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "dynamic upload cancelled",
                ));
            }
            tx_zip.blocking_send(UploadChunk::Data(chunk)).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "device upload channel closed",
                )
            })
        })?;
        writer.write_static_files(&orig_ipa, &app_dir_static, &static_files)?;
        Ok::<StreamingIpaWriter, QlError>(writer)
    });

    let upload_fut = device_svc.install_streaming_ipa(
        udid,
        &remote_ipa_name,
        est_total_bytes,
        rx,
        dev_cb,
        stream_cancel.clone(),
    );
    tokio::pin!(upload_fut);

    let sign_fut = authenticate_and_sign_apple_id(
        req,
        app_dir,
        report,
        custom_ent,
        store,
        on_progress,
        cancel,
    );
    tokio::pin!(sign_fut);

    let mut sign_res: Option<Option<ManagedAppRecord>> = None;
    let mut static_writer: Option<Result<StreamingIpaWriter, QlError>> = None;
    let mut upload_early_res: Option<Result<(), QlError>> = None;

    while sign_res.is_none() || (static_writer.is_none() && upload_early_res.is_none()) {
        tokio::select! {
            res = &mut sign_fut, if sign_res.is_none() => {
                match res {
                    Ok(managed) => {
                        signing_done.store(true, Ordering::Release);
                        let pct = last_pct.load(Ordering::Relaxed);
                        if upload_early_res.is_none() {
                            let mapped = 72 + ((u16::from(pct) * 16) / 100) as u8;
                            on_progress(StageProgress {
                                stage: "uploading".to_owned(),
                                percent: mapped.min(88),
                                message: format!("Streaming bundle to device ({pct}%)"),
                                terminal: false,
                            });
                        }
                        sign_res = Some(managed);
                    }
                    Err(err) => {
                        stream_cancel.cancel();
                        drop(tx);
                        if upload_early_res.is_none() {
                            let _ = upload_fut.await;
                        }
                        if static_writer.is_none() {
                            let _ = static_task.await;
                        }
                        return Err(err);
                    }
                }
            }
            res = &mut static_task, if static_writer.is_none() && upload_early_res.is_none() => {
                match res {
                    Ok(Ok(w)) => static_writer = Some(Ok(w)),
                    Ok(Err(e)) => {
                        stream_cancel.cancel();
                        static_writer = Some(Err(e));
                    }
                    Err(e) => {
                        stream_cancel.cancel();
                        static_writer = Some(Err(join_err(e)));
                    }
                }
            }
            res = &mut upload_fut, if upload_early_res.is_none() => {
                stream_cancel.cancel();
                upload_early_res = Some(res);
            }
        }
    }

    let managed = sign_res.flatten();
    if cancel.is_cancelled() {
        stream_cancel.cancel();
        drop(tx);
        if upload_early_res.is_none() {
            let _ = upload_fut.await;
        }
        if static_writer.is_none() {
            let _ = static_task.await;
        }
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    let writer = match (upload_early_res, static_writer) {
        (None, Some(Ok(w))) => w,
        (early, completed_static) => {
            stream_cancel.cancel();
            drop(tx);
            if early.is_none() {
                let _ = upload_fut.await;
            }
            if completed_static.is_none() {
                let _ = static_task.await;
            }
            return Ok((managed, false));
        }
    };

    if let Some(refresh) = &req.refresh
        && let Err(error) = refresh.check_current(store)
    {
        stream_cancel.cancel();
        drop(tx);
        let _ = upload_fut.await;
        return Err(error);
    }

    let app_dir_delta = app_dir.to_path_buf();
    let mut phase2_task = tokio::task::spawn_blocking(move || {
        let mut w = writer;
        w.write_remaining_bundle_files(&app_dir_delta)?;
        w.finish()?;
        tx.blocking_send(UploadChunk::Finish).map_err(|_| {
            QlError::new(
                ErrorCode::DeviceTransportError,
                "device upload stream closed before finish",
                true,
            )
        })?;
        Ok::<(), QlError>(())
    });

    let mut phase2_done = false;
    let mut upload_result: Option<Result<(), QlError>> = None;
    while upload_result.is_none() {
        tokio::select! {
            res = &mut phase2_task, if !phase2_done => {
                phase2_done = true;
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => {
                        stream_cancel.cancel();
                        let _ = upload_fut.await;
                        if cancel.is_cancelled() {
                            return Err(QlError::new(
                                ErrorCode::JobCancelled,
                                "job cancelled",
                                false,
                            ));
                        }
                        return Ok((managed, false));
                    }
                    Err(e) => {
                        stream_cancel.cancel();
                        let _ = upload_fut.await;
                        return Err(join_err(e));
                    }
                }
            }
            res = &mut upload_fut => {
                if res.is_err() {
                    stream_cancel.cancel();
                }
                upload_result = Some(res);
            }
        }
    }

    if !phase2_done {
        let _ = phase2_task.await;
    }

    match upload_result {
        Some(Ok(())) => Ok((managed, true)),
        Some(Err(err))
            if !cancel.is_cancelled()
                && !installation_started.load(Ordering::Acquire)
                && matches!(
                    err.code,
                    ErrorCode::DeviceTransportError | ErrorCode::DeviceWifiAsleep
                ) =>
        {
            Ok((managed, false))
        }
        Some(Err(err)) => Err(err),
        None => Ok((managed, false)),
    }
}

/// Executes the 6-stage sideload / export / install pipeline with cancellation support.
pub async fn run_sideload_job(
    mut req: JobRequest,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
) -> Result<SideloadOutcome, QlError> {
    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    let signing = req.signing_plan()?;
    let _install_guard = match (
        req.signing_mode,
        req.install_on_local_mac,
        req.target_udid.as_deref(),
    ) {
        (SigningMode::ExportIpa, _, _) => None,
        (_, true, _) => Some(store.reserve_install("local-mac")?),
        (_, false, Some(target)) => Some(store.reserve_install(target)?),
        _ => None,
    };
    if let Some(refresh) = &req.refresh {
        refresh.check_current(store)?;
    }

    // Fast path: Normal Install preserves original IPA bytes untouched
    if signing == SigningPlan::Original {
        let udid = req.target_udid.as_deref().ok_or_else(|| {
            QlError::new(
                ErrorCode::DeviceTransportError,
                "target device UDID is required for Normal Install",
                false,
            )
        })?;
        let cb_clone = Arc::clone(&on_progress);
        let dev_cb: ql_device::ProgressCallback = Arc::new(move |p: InstallProgress| {
            cb_clone(StageProgress {
                stage: p.stage,
                percent: p.percent,
                message: p.message,
                terminal: false,
            });
        });
        device_svc
            .install_signed_ipa(udid, &req.ipa_path, req.upload_chunk_mb, dev_cb, cancel)
            .await?;
        on_progress(StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: "Installed signed IPA".to_owned(),
            terminal: true,
        });
        return Ok(SideloadOutcome::Installed);
    }

    let mut staged = None;
    let mut refresh_error = None;
    let mut pinned = None;
    if req.auto_refresh
        && signing == SigningPlan::AppleId
        && req.signing_mode != SigningMode::ExportIpa
        && !req.install_on_local_mac
    {
        if req
            .refresh
            .as_ref()
            .is_some_and(|refresh| refresh.cached_inputs)
        {
            pinned = Some(pin_cached_inputs(&req.ipa_path)?);
            if let Some(refresh) = &req.refresh {
                refresh.check_current(store)?;
            }
        } else {
            let request = req.clone();
            match tokio::task::spawn_blocking(move || StagedInputs::stage(request))
                .await
                .map_err(join_err)?
            {
                Ok((request, inputs)) => {
                    req = request;
                    staged = Some(inputs);
                }
                Err(error) => {
                    if req.refresh.is_some() {
                        return Err(error);
                    }
                    req.auto_refresh = false;
                    refresh_error = Some(error);
                }
            }
        }
    }
    let _pinned = pinned;

    // Stage 1: Unpacking
    on_progress(StageProgress {
        stage: "unpacking".to_owned(),
        percent: 10,
        message: "Unpacking IPA safely".to_owned(),
        terminal: false,
    });
    let work_dir = std::env::temp_dir().join(format!("ql-job-{}", Uuid::new_v4()));
    let mut temp_guard = TempGuard(vec![work_dir.clone()]);

    let ipa_path_for_unpack = req.ipa_path.clone();
    let work_dir_for_unpack = work_dir.clone();
    let ignore_preflight = req.ignore_preflight_errors;
    let (app_dir, report) = tokio::task::spawn_blocking(move || {
        let app_dir = unpack_ipa_safe(&ipa_path_for_unpack, &work_dir_for_unpack)?;
        let report = analyze_app_bundle(&app_dir, ignore_preflight)?;
        Ok::<_, QlError>((app_dir, report))
    })
    .await
    .map_err(join_err)??;

    if !report.errors.is_empty() {
        let code = if report.is_encrypted {
            ErrorCode::IpaEncryptedBinary
        } else {
            ErrorCode::IpaUnsupportedBundle
        };
        return Err(QlError::new(code, report.errors.join("; "), false));
    }

    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    // Stage 2: Patching
    on_progress(StageProgress {
        stage: "patching".to_owned(),
        percent: 25,
        message: "Applying IPA modifications and tweaks".to_owned(),
        terminal: false,
    });
    let app_dir_patch = app_dir.clone();
    let recipe_clone = req.recipe.clone();
    let _notes =
        tokio::task::spawn_blocking(move || apply_patch_recipe(&app_dir_patch, &recipe_clone))
            .await
            .map_err(join_err)??;

    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    // Stage 3 & 4: Authenticating & Signing (unless exporting unsigned)
    // When Dynamic Upload is enabled for Apple ID Sideload on a real iOS device,
    // stream immutable static assets into a single remote `.ipa` over AFC concurrently
    // with Apple Auth & inside-out signing.
    let mut pending_managed_app: Option<ManagedAppRecord> = None;
    let mut installed_dynamically = false;
    let should_sign = signing != SigningPlan::Unsigned;
    if should_sign {
        let custom_ent = match &req.custom_entitlements_path {
            Some(p) => Some(std::fs::read_to_string(p).map_err(|e| {
                QlError::new(
                    ErrorCode::IpaInvalidPlist,
                    format!("failed reading custom entitlements: {e}"),
                    false,
                )
            })?),
            None => None,
        };

        if signing == SigningPlan::Pkcs12
            && let Some(p12_path) = &req.p12_path
        {
            on_progress(StageProgress {
                stage: "signing".to_owned(),
                percent: 55,
                message: "Signing bundle inside-out (.p12)".to_owned(),
                terminal: false,
            });
            let p12_bytes = std::fs::read(p12_path).map_err(|e| {
                QlError::new(
                    ErrorCode::Internal,
                    format!("failed reading .p12 certificate: {e}"),
                    false,
                )
            })?;
            let mp_bytes = match &req.mobileprovision_path {
                Some(mp) => Some(std::fs::read(mp).map_err(|e| {
                    QlError::new(
                        ErrorCode::IpaInvalidPlist,
                        format!("failed reading .mobileprovision: {e}"),
                        false,
                    )
                })?),
                None => None,
            };
            let pass = SecretString::new(req.p12_password.clone().unwrap_or_default());
            let app_dir_sign = app_dir.clone();
            let target_udid = req.target_udid.clone();
            tokio::task::spawn_blocking(move || {
                let id = SigningIdentity::Pkcs12 {
                    p12_bytes: &p12_bytes,
                    password: &pass,
                    mobileprovision: mp_bytes.as_deref(),
                };
                sign_app_bundle_inside_out(
                    &app_dir_sign,
                    &id,
                    custom_ent.as_deref(),
                    target_udid.as_deref(),
                )
            })
            .await
            .map_err(join_err)??;
        } else if signing == SigningPlan::AdHoc {
            on_progress(StageProgress {
                stage: "signing".to_owned(),
                percent: 55,
                message: "Signing bundle inside-out (Ad-hoc)".to_owned(),
                terminal: false,
            });
            let app_dir_sign = app_dir.clone();
            let target_udid = req.target_udid.clone();
            tokio::task::spawn_blocking(move || {
                sign_app_bundle_inside_out(
                    &app_dir_sign,
                    &SigningIdentity::AdHoc,
                    custom_ent.as_deref(),
                    target_udid.as_deref(),
                )
            })
            .await
            .map_err(join_err)??;
        } else if req.dynamic_upload
            && req.signing_mode == SigningMode::AppleIdSideload
            && !req.install_on_local_mac
            && device_svc.supports_streaming_ipa()
            && let Some(udid) = req.target_udid.as_deref()
        {
            let (managed, installed) = run_dynamic_apple_id_install(
                &req,
                udid,
                &app_dir,
                &report,
                custom_ent,
                store,
                device_svc,
                &on_progress,
                &cancel,
            )
            .await?;
            pending_managed_app = managed;
            installed_dynamically = installed;
        } else {
            pending_managed_app = authenticate_and_sign_apple_id(
                &req,
                &app_dir,
                &report,
                custom_ent,
                store,
                &on_progress,
                &cancel,
            )
            .await?;
        }
    }

    if cancel.is_cancelled() && !installed_dynamically {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    // Export IPA mode
    if req.signing_mode == SigningMode::ExportIpa {
        let out_ipa = req.export_path.clone().ok_or_else(|| {
            QlError::new(
                ErrorCode::Internal,
                "export_path is required for Export IPA mode",
                false,
            )
        })?;
        on_progress(StageProgress {
            stage: "exporting".to_owned(),
            percent: 85,
            message: format!("Packing {}", out_ipa.display()),
            terminal: false,
        });
        let work_dir_pack = work_dir.clone();
        let out_ipa_pack = out_ipa.clone();
        tokio::task::spawn_blocking(move || pack_ipa(&work_dir_pack, &out_ipa_pack))
            .await
            .map_err(join_err)??;
        let status_label = match signing {
            SigningPlan::Original | SigningPlan::Unsigned => "unsigned",
            SigningPlan::AdHoc => "ad-hoc-signed",
            SigningPlan::Pkcs12 => "certificate-signed",
            SigningPlan::AppleId => "Apple ID-signed",
        };
        on_progress(StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: format!("Exported {status_label} IPA to {}", out_ipa.display()),
            terminal: true,
        });
        return Ok(SideloadOutcome::Exported(out_ipa));
    }

    // Local Apple Silicon Mac Wrapper install
    if req.install_on_local_mac {
        on_progress(StageProgress {
            stage: "installing".to_owned(),
            percent: 85,
            message: "Wrapping iOS app for Apple Silicon Mac".to_owned(),
            terminal: false,
        });
        let installed = local_mac::install_wrapped_ios_app(&app_dir, Path::new("/Applications"))?;
        on_progress(StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: format!("Installed to {}", installed.display()),
            terminal: true,
        });
        return Ok(SideloadOutcome::Wrapped(installed));
    }

    if !installed_dynamically {
        let udid = req.target_udid.as_deref().ok_or_else(|| {
            QlError::new(
                ErrorCode::DeviceTransportError,
                "target device UDID is required",
                false,
            )
        })?;
        let cb_clone = Arc::clone(&on_progress);
        let dev_cb: ql_device::ProgressCallback = Arc::new(move |p: InstallProgress| {
            let mapped_pct = match p.stage.as_str() {
                "uploading" => 72 + ((u16::from(p.percent) * 16) / 100) as u8,
                "installing" => 89 + ((u16::from(p.percent) * 10) / 100) as u8,
                _ => p.percent,
            };
            cb_clone(StageProgress {
                stage: p.stage,
                percent: mapped_pct.min(99),
                message: p.message,
                terminal: false,
            });
        });

        // Standard path (or automatic fallback): pack signed .ipa and install via AFC
        on_progress(StageProgress {
            stage: "packing".to_owned(),
            percent: 70,
            message: "Packing signed IPA".to_owned(),
            terminal: false,
        });
        let staged_ipa = std::env::temp_dir().join(format!("ql-signed-{}.ipa", Uuid::new_v4()));
        temp_guard.0.push(staged_ipa.clone());

        let work_dir_pack = work_dir.clone();
        let staged_ipa_pack = staged_ipa.clone();
        tokio::task::spawn_blocking(move || pack_ipa(&work_dir_pack, &staged_ipa_pack))
            .await
            .map_err(join_err)??;

        if let Some(refresh) = &req.refresh {
            refresh.check_current(store)?;
        }
        device_svc
            .install_signed_ipa(udid, &staged_ipa, req.upload_chunk_mb, dev_cb, cancel)
            .await?;
    }

    let outcome = finish_install(
        store,
        pending_managed_app,
        staged,
        req.refresh.as_ref(),
        refresh_error,
    );
    let (stage, message) = match &outcome {
        SideloadOutcome::InstalledWithoutRefresh(error) => (
            "installed_with_warning",
            format!(
                "Installed on device. Auto-Refresh state was not saved: {}",
                error.message
            ),
        ),
        _ => ("completed", "Installation complete".to_owned()),
    };
    if matches!(outcome, SideloadOutcome::Installed)
        && req.auto_refresh
        && signing == SigningPlan::AppleId
    {
        persist_app_icon(&report.bundle_id, report.icon_base64.as_deref());
    }
    on_progress(StageProgress {
        stage: stage.to_owned(),
        percent: 100,
        message,
        terminal: true,
    });
    Ok(outcome)
}

fn finish_install(
    store: &StateStore,
    record: Option<ManagedAppRecord>,
    staged: Option<StagedInputs>,
    refresh: Option<&RefreshIdentity>,
    refresh_error: Option<QlError>,
) -> SideloadOutcome {
    if let Some(error) = refresh_error {
        return SideloadOutcome::InstalledWithoutRefresh(error);
    }
    let Some(record) = record else {
        return SideloadOutcome::Installed;
    };
    let revision = refresh.map(|refresh| refresh.revision.as_str());
    match store.publish_managed_app(&record, revision) {
        Ok(previous) => {
            if let Some(inputs) = staged {
                inputs.publish();
            }
            for old in &previous {
                cleanup_managed_files(store, old);
            }
            SideloadOutcome::Installed
        }
        Err(error) => SideloadOutcome::InstalledWithoutRefresh(error),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::refresh::{RefreshRetry, record_refresh_retry, retry_key};
    use chrono::{DateTime, Duration};

    #[test]
    fn remote_anisette_defaults_on_and_preserves_saved_permissions() {
        let defaults = AppSettings::default();
        assert!(defaults.has_remote_consent());
        let mut saved = serde_json::to_value(defaults).unwrap();
        saved["remote_consent_accepted"] = serde_json::json!(false);
        assert!(
            !serde_json::from_value::<AppSettings>(saved.clone())
                .unwrap()
                .has_remote_consent()
        );
        saved
            .as_object_mut()
            .unwrap()
            .remove("remote_consent_accepted");
        assert!(
            !serde_json::from_value::<AppSettings>(saved.clone())
                .unwrap()
                .has_remote_consent()
        );
        saved["remote_consent_accepted"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<AppSettings>(saved.clone())
                .unwrap()
                .has_remote_consent()
        );
        for version in [0, 1, 3] {
            saved["remote_consent_revision"] = serde_json::json!(version);
            assert!(
                !serde_json::from_value::<AppSettings>(saved.clone())
                    .unwrap()
                    .has_remote_consent()
            );
        }
        saved
            .as_object_mut()
            .unwrap()
            .remove("remote_consent_revision");
        assert!(
            !serde_json::from_value::<AppSettings>(saved)
                .unwrap()
                .has_remote_consent()
        );
    }

    #[test]
    fn refresh_threshold_defaults_to_120_hours_and_preserves_saved_value() {
        let defaults = AppSettings::default();
        assert_eq!(defaults.refresh_window_hours, 120);

        let mut saved = serde_json::to_value(&defaults).unwrap();
        assert_eq!(
            serde_json::from_value::<AppSettings>(saved.clone())
                .unwrap()
                .refresh_window_hours,
            120
        );

        saved
            .as_object_mut()
            .unwrap()
            .remove("refresh_window_hours");
        assert_eq!(
            serde_json::from_value::<AppSettings>(saved.clone())
                .unwrap()
                .refresh_window_hours,
            120
        );

        saved["refresh_window_hours"] = serde_json::json!(48);
        assert_eq!(
            serde_json::from_value::<AppSettings>(saved)
                .unwrap()
                .refresh_window_hours,
            48
        );

        let store = StateStore::open_in_memory().unwrap();
        let now = Utc::now();
        let mut due_app = sample_app("due-120", 120, "active", true);
        due_app.profile_expires_at = now + Duration::hours(120);
        let mut fresh_app = sample_app("fresh-144", 144, "active", true);
        fresh_app.profile_expires_at = now + Duration::hours(144);
        store.upsert_managed_app(&due_app).unwrap();
        store.upsert_managed_app(&fresh_app).unwrap();

        let due =
            AutoRefreshScheduler::apps_due_for_refresh(&store, now, defaults.refresh_window_hours)
                .unwrap();
        assert_eq!(due, vec![due_app]);
    }
    #[test]
    fn selecting_an_apple_team_and_renewing_ids_is_order_independent() {
        let alpha = DeveloperTeam {
            team_id: "ALPHA".into(),
            name: "Alpha".into(),
            is_paid: false,
        };
        let beta = DeveloperTeam {
            team_id: "BETA".into(),
            name: "Beta".into(),
            is_paid: true,
        };
        for teams in [
            vec![alpha.clone(), beta.clone()],
            vec![beta.clone(), alpha.clone()],
        ] {
            assert_eq!(select_team(&teams, Some("ALPHA")).unwrap(), &alpha);
            assert_eq!(
                select_team(&teams, None).unwrap_err().code,
                ErrorCode::AppleTeamSelectionRequired
            );
        }
        assert_eq!(
            select_team(&[beta], Some("ALPHA")).unwrap_err().code,
            ErrorCode::AppleSigningIdentityChanged
        );

        let mut app = sample_app("fixture", 24, "active", true);
        app.signed_bundle_id = "com.fixture.ALPHA".to_owned();
        let extensions =
            BTreeMap::from([("PlugIns/Demo.appex".into(), "com.fixture.ALPHA.demo".into())]);
        let identity = RefreshIdentity {
            app,
            revision: "fixture".to_owned(),
            extensions: Some(extensions.clone()),
            cached_inputs: true,
            imported_key: None,
        };
        identity
            .validate_bundle("com.fixture.ALPHA", &extensions)
            .unwrap();
        assert!(
            identity
                .validate_bundle("com.fixture.BETA", &extensions)
                .is_err()
        );
        assert!(
            identity
                .validate_bundle("com.fixture.ALPHA", &BTreeMap::new())
                .is_err()
        );
    }

    #[test]
    fn signing_plan_does_not_treat_a_configured_p12_as_an_implicit_install_mode() {
        let mut request: JobRequest = serde_json::from_value(serde_json::json!({
            "ipa_path": "fixture.ipa", "target_udid": "fixture", "install_on_local_mac": false,
            "signing_mode": "ad_hoc_sign", "export_signed": false, "p12_path": "fixture.p12",
            "recipe": PatchRecipe::default(), "auto_refresh": false, "ignore_preflight_errors": false,
            "upload_chunk_mb": 1,
        })).unwrap();
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::AdHoc);
        request.signing_mode = SigningMode::NormalInstall;
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::Original);
        request.signing_mode = SigningMode::Pkcs12;
        assert_eq!(
            request.signing_plan().unwrap_err().code,
            ErrorCode::ConfigInvalid
        );
        request.mobileprovision_path = Some("fixture.mobileprovision".into());
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::Pkcs12);
        request.signing_mode = SigningMode::AppleIdSideload;
        request.apple_id = Some("fixture@example.invalid".into());
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::AppleId);
        request.reuse_development_p12 = true;
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::AppleId);
        request.signing_mode = SigningMode::ExportIpa;
        request.export_path = Some("export.ipa".into());
        request.export_signed = true;
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::AppleId);
        request.reuse_development_p12 = false;
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::Pkcs12);
        request.export_signed = false;
        assert_eq!(request.signing_plan().unwrap(), SigningPlan::Unsigned);
    }

    #[tokio::test]
    async fn login_does_not_start_networking_when_remote_anisette_is_disabled() {
        let store = StateStore::open_in_memory().unwrap();
        let settings = AppSettings {
            remote_consent_accepted: false,
            ..AppSettings::default()
        };
        let result = start_apple_login(
            &store,
            &settings,
            "fixture@example.invalid",
            &SecretString::new("fixture".to_owned()),
            false,
            false,
        )
        .await;
        assert!(
            matches!(result, Err(error) if error.code == ErrorCode::RemoteAnisetteConsentRequired)
        );
        assert!(
            store
                .get_setting::<serde_json::Value>("anisette_v3_state")
                .unwrap()
                .is_none()
        );
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn applying_team_scope_is_idempotent(
            bundle in "[a-zA-Z][a-zA-Z0-9.]{0,80}",
            team in "[A-Z0-9]{1,10}",
            already_scoped in any::<bool>(),
        ) {
            let suffix = format!(".{team}");
            let extended = format!("{bundle}{suffix}");
            let raw = if already_scoped { &extended } else { &bundle };
            let scoped = team_scoped_bundle_id(raw, &team);
            prop_assert!(scoped.ends_with(&suffix));
            prop_assert!(scoped == *raw || scoped == extended);
            if raw.ends_with(&suffix) {
                prop_assert_eq!(&scoped, raw);
            }
            prop_assert_eq!(team_scoped_bundle_id(&scoped, &team), scoped);
        }

        #[test]
        fn refresh_window_matches_integer_timestamp_model(
            window in prop_oneof![Just(i64::MAX), Just(i64::MIN), -48i64..240],
            interval in proptest::option::of(prop_oneof![
                Just(i64::MAX), Just(i64::MIN), -60i64..1800,
            ]),
            last_minutes in proptest::option::of(-1800i64..60),
            profile_hours in -12i64..144,
            cert_hours in proptest::option::of(-12i64..144),
        ) {
            let store = StateStore::open_in_memory().unwrap();
            let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
            let mut app = sample_app("model", 0, "active", true);
            app.profile_expires_at = now + Duration::hours(profile_hours);
            app.cert_expires_at = cert_hours.map(|hours| now + Duration::hours(hours));
            app.last_refreshed_at = last_minutes.map(|mins| now + Duration::minutes(mins));
            store.upsert_managed_app(&app).unwrap();

            let expected = match interval {
                Some(interval) => last_minutes.is_none_or(|last| last <= -interval.max(1)),
                None => last_minutes.is_none_or(|last| last <= -720)
                    && profile_hours.min(cert_hours.unwrap_or(i64::MAX)) <= window.max(1),
            };
            let actual = AutoRefreshScheduler::apps_due_for_refresh_with_interval(
                &store, now, window, interval,
            ).unwrap();
            prop_assert_eq!(!actual.is_empty(), expected);
        }

        #[test]
        fn persisted_refresh_retry_saturates(
            previous in prop_oneof![0u32..32, any::<u32>(), Just(u32::MAX)],
        ) {
            let store = StateStore::open_in_memory().unwrap();
            let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
            let key = retry_key("model");
            store.set_setting(&key, &RefreshRetry { failures: previous, retry_at: now }).unwrap();
            record_refresh_retry(&store, "model", now).unwrap();
            let retry = store.get_setting::<RefreshRetry>(&key).unwrap().unwrap();
            const MINUTES: [i64; 8] = [5, 10, 20, 40, 80, 160, 320, 640];
            prop_assert_eq!(retry.retry_at, now + Duration::minutes(MINUTES[previous.min(7) as usize]));
            prop_assert_eq!(retry.failures, previous.saturating_add(1));
        }
    }

    #[test]
    fn team_scoping_is_idempotent() {
        let scoped = team_scoped_bundle_id("com.example.fixture", "TEAM123");
        assert_eq!(scoped, "com.example.fixture.TEAM123");
        assert_eq!(team_scoped_bundle_id(&scoped, "TEAM123"), scoped);
        assert_eq!(
            team_scoped_bundle_id("com.example.BTEAM123", "TEAM123"),
            "com.example.BTEAM123.TEAM123"
        );
    }

    #[test]
    fn apple_id_provisioning_uses_the_ids_written_to_the_extensions() {
        let app = tempfile::tempdir().unwrap();
        let plugin = app.path().join("PlugIns/Widget.appex");
        std::fs::create_dir_all(&plugin).unwrap();
        for (directory, id) in [
            (app.path(), "com.example.fixture"),
            (plugin.as_path(), "com.example.fixture.Widget"),
        ] {
            std::fs::write(
                directory.join("Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"#
                ),
            )
            .unwrap();
        }
        let report = prepare_apple_id_bundle(app.path(), "TEAM123", false).unwrap();
        assert_eq!(report.bundle_id, "com.example.fixture.TEAM123");
        assert_eq!(report.plugins.len(), 1);
        assert_eq!(
            report.plugins[0].bundle_id,
            "com.example.fixture.TEAM123.Widget"
        );
        assert_eq!(
            prepare_apple_id_bundle(app.path(), "TEAM123", false).unwrap(),
            report
        );
    }

    #[test]
    fn failed_refresh_observes_persisted_exponential_backoff() {
        let store = StateStore::open_in_memory().unwrap();
        let now = Utc::now();
        let mut app = sample_app("backoff", 1, "active", true);
        app.last_refreshed_at = None;
        store.upsert_managed_app(&app).unwrap();
        record_refresh_retry(&store, &app.id, now).unwrap();
        record_refresh_retry(&store, &app.id, now).unwrap();
        assert!(
            AutoRefreshScheduler::apps_due_for_refresh(&store, now + Duration::minutes(9), 48)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            AutoRefreshScheduler::apps_due_for_refresh(&store, now + Duration::minutes(10), 48)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn signing_out_preserves_signing_keys_and_removing_an_account_erases_them() {
        let store = StateStore::open_in_memory().unwrap();
        let dir = std::env::temp_dir().join(format!("ql-account-removal-{}", Uuid::new_v4()));
        let _cleanup = TempGuard(vec![dir.clone()]);
        let vault = LocalVaultSecretStore::new(dir);
        let account = "first@example.invalid";
        let fixture = SecretString::new("test fixture".to_owned());
        let removed = [
            format!("pw:{account}"),
            format!("session:{account}"),
            format!("devkey:{account}:FIRSTTEAM"),
            format!("devkey:{account}:SECONDTEAM"),
            format!("imported-devkey:{account}:FIRSTTEAM:fingerprint"),
        ];
        let preserved = "session:next@example.invalid";
        for key in removed.iter().map(String::as_str).chain([preserved]) {
            vault.set_secret(KEYCHAIN_SERVICE, key, &fixture).unwrap();
        }
        remove_account_with_vault(&store, &vault, account, false).unwrap();
        for key in &removed[..2] {
            assert!(vault.get_secret(KEYCHAIN_SERVICE, key).unwrap().is_none());
        }
        for key in &removed[2..] {
            assert!(vault.get_secret(KEYCHAIN_SERVICE, key).unwrap().is_some());
        }
        remove_account_with_vault(&store, &vault, account, true).unwrap();
        for key in &removed {
            assert!(vault.get_secret(KEYCHAIN_SERVICE, key).unwrap().is_none());
        }
        assert!(
            vault
                .get_secret(KEYCHAIN_SERVICE, preserved)
                .unwrap()
                .is_some()
        );
    }

    fn sample_app(id: &str, expires_in_hours: i64, status: &str, auto: bool) -> ManagedAppRecord {
        let now = Utc::now();
        ManagedAppRecord {
            id: id.to_owned(),
            device_udid: "00008130-001234567890001E".to_owned(),
            apple_id: "user@example.invalid".to_owned(),
            team_id: "TEAM123".to_owned(),
            original_bundle_id: format!("com.example.{id}"),
            signed_bundle_id: format!("com.example.{id}.team"),
            app_name: "Demo".to_owned(),
            ipa_storage_path: "/tmp/demo.ipa".to_owned(),
            recipe_json: "{}".to_owned(),
            signing_mode: "apple_id_sideload".to_owned(),
            cert_expires_at: Some(now + Duration::days(300)),
            profile_expires_at: now + Duration::hours(expires_in_hours),
            auto_refresh: auto,
            last_refreshed_at: None,
            last_error: None,
            status: status.to_owned(),
        }
    }

    #[test]
    fn managed_app_commit_keeps_the_previous_row_and_file_when_the_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("state.db");
        let store = StateStore::open(&db_path).unwrap();
        let old_path = dir.path().join("old.ipa");
        std::fs::write(&old_path, b"old ipa").unwrap();
        let mut old = sample_app("same-id", 24, "active", true);
        old.ipa_storage_path = old_path.display().to_string();
        store.upsert_managed_app(&old).unwrap();

        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TRIGGER deny_update BEFORE UPDATE ON managed_apps
             BEGIN SELECT RAISE(ABORT, 'synthetic update failure'); END;",
        )
        .unwrap();

        let new_path = dir.path().join("new.ipa");
        std::fs::write(&new_path, b"new ipa").unwrap();
        let mut new = sample_app("same-id", 48, "active", true);
        new.ipa_storage_path = new_path.display().to_string();
        new.recipe_json = r#"{"custom_bundle_id":"fixture"}"#.to_owned();
        assert!(matches!(
            finish_install(&store, Some(new.clone()), None, None, None),
            SideloadOutcome::InstalledWithoutRefresh(_)
        ));
        assert_eq!(store.managed_app("same-id").unwrap().unwrap(), old);
        assert!(old_path.exists());

        db.execute_batch("DROP TRIGGER deny_update").unwrap();
        assert_eq!(
            finish_install(&store, Some(new.clone()), None, None, None),
            SideloadOutcome::Installed
        );
        assert_eq!(store.managed_app("same-id").unwrap().unwrap(), new);
        assert!(new_path.exists());
    }

    #[test]
    fn scheduler_selects_only_due_active_apps_within_48h_window() {
        let store = StateStore::open_in_memory().unwrap();
        store
            .upsert_managed_app(&sample_app("due", 24, "active", true))
            .unwrap();
        store
            .upsert_managed_app(&sample_app("fresh", 120, "active", true))
            .unwrap();
        store
            .upsert_managed_app(&sample_app("paused_2fa", 12, "needs_reauth", true))
            .unwrap();
        store
            .upsert_managed_app(&sample_app("disabled", 12, "active", false))
            .unwrap();

        let due = AutoRefreshScheduler::apps_due_for_refresh(&store, Utc::now(), 48).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, "due");
    }

    #[test]
    fn scheduler_excludes_local_mac_udid() {
        let Some(mac_udid) = local_mac::local_mac_udid() else {
            return;
        };
        let store = StateStore::open_in_memory().unwrap();
        let mut mac_app = sample_app("mac_app", 1, "active", true);
        mac_app.device_udid = mac_udid;
        store.upsert_managed_app(&mac_app).unwrap();

        let due = AutoRefreshScheduler::apps_due_for_refresh_with_interval(
            &store,
            Utc::now(),
            48,
            Some(1),
        )
        .unwrap();
        assert!(due.is_empty());
    }

    #[test]
    fn partition_bundle_files_separates_static_assets_from_signing_files() {
        let dir = std::env::temp_dir().join(format!("ql-part-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("_CodeSignature")).unwrap();
        std::fs::create_dir_all(dir.join("Frameworks")).unwrap();
        std::fs::create_dir_all(dir.join("Custom/Sub.framework")).unwrap();
        std::fs::create_dir_all(dir.join("Extensions/Widget.appex")).unwrap();
        std::fs::create_dir_all(dir.join("en.lproj")).unwrap();

        std::fs::write(dir.join("Assets.car"), b"asset-bytes").unwrap();
        std::fs::write(dir.join("en.lproj/Localizable.strings"), b"strings").unwrap();
        std::fs::write(dir.join("Info.plist"), b"<plist/>").unwrap();
        std::fs::write(dir.join("embedded.mobileprovision"), b"prov").unwrap();
        std::fs::write(dir.join("_CodeSignature/CodeResources"), b"sig").unwrap();
        std::fs::write(dir.join("Frameworks/helper.dylib"), b"dylib").unwrap();
        std::fs::write(dir.join("Custom/Sub.framework/Info.plist"), b"<plist/>").unwrap();
        std::fs::write(dir.join("Extensions/Widget.appex/Info.plist"), b"<plist/>").unwrap();
        let mut macho = vec![0u8; 32];
        macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        std::fs::write(dir.join("DemoApp"), &macho).unwrap();

        let (static_files, mutable_files) = partition_bundle_files(&dir).unwrap();
        let static_set: HashSet<String> = static_files
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        let mutable_set: HashSet<String> = mutable_files
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();

        assert!(static_set.contains("Assets.car"));
        assert!(static_set.contains("en.lproj/Localizable.strings"));
        assert_eq!(static_set.len(), 2);

        assert!(mutable_set.contains("Info.plist"));
        assert!(mutable_set.contains("embedded.mobileprovision"));
        assert!(mutable_set.contains("_CodeSignature/CodeResources"));
        assert!(mutable_set.contains("Frameworks/helper.dylib"));
        assert!(mutable_set.contains("Custom/Sub.framework/Info.plist"));
        assert!(mutable_set.contains("Extensions/Widget.appex/Info.plist"));
        assert!(mutable_set.contains("DemoApp"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct MockStreamingDeviceService {
        cancelled_observed: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl DeviceService for MockStreamingDeviceService {
        async fn list_devices(&self) -> Result<Vec<ql_device::DeviceSummary>, QlError> {
            Ok(vec![])
        }

        async fn install_signed_ipa(
            &self,
            _udid: &str,
            _ipa_path: &Path,
            _chunk_mb: usize,
            _progress: ql_device::ProgressCallback,
            _cancel: CancellationToken,
        ) -> Result<(), QlError> {
            Ok(())
        }

        async fn list_installed_apps(
            &self,
            _udid: &str,
        ) -> Result<Vec<ql_device::InstalledAppInfo>, QlError> {
            Ok(vec![])
        }

        async fn export_pairing_file(&self, _udid: &str) -> Result<Vec<u8>, QlError> {
            Ok(vec![])
        }

        async fn inject_pairing_file(
            &self,
            _udid: &str,
            _bundle_id: &str,
            _remote_path: &str,
            _data: &[u8],
        ) -> Result<(), QlError> {
            Ok(())
        }

        fn supports_streaming_ipa(&self) -> bool {
            true
        }

        async fn install_streaming_ipa(
            &self,
            _udid: &str,
            _remote_file_name: &str,
            _estimated_total_bytes: u64,
            mut chunks_rx: tokio::sync::mpsc::Receiver<UploadChunk>,
            _progress: ql_device::ProgressCallback,
            cancel: CancellationToken,
        ) -> Result<(), QlError> {
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        self.cancelled_observed.store(true, Ordering::SeqCst);
                        return Err(QlError::new(ErrorCode::JobCancelled, "cancelled", false));
                    }
                    msg = chunks_rx.recv() => {
                        if msg.is_none() {
                            return Err(QlError::new(ErrorCode::JobCancelled, "closed", false));
                        }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn dynamic_upload_aborts_stream_immediately_when_auth_fails() {
        let base = std::env::temp_dir().join(format!("ql-dyn-abort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let app = src.join("Payload/Demo.app");
        std::fs::create_dir_all(&app).unwrap();
        let plist_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.example.demo</string>
  <key>CFBundleDisplayName</key><string>Demo</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleExecutable</key><string>Demo</string>
</dict></plist>"#;
        std::fs::write(app.join("Info.plist"), plist_xml).unwrap();
        std::fs::write(app.join("Assets.car"), vec![0x42u8; 64 * 1024]).unwrap();
        // Minimal arm64 Mach-O header
        let mut macho = vec![0u8; 64];
        macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        macho[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        std::fs::write(app.join("Demo"), &macho).unwrap();

        let ipa = base.join("demo.ipa");
        pack_ipa(&src, &ipa).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let cancelled_observed = Arc::new(AtomicBool::new(false));
        let svc = MockStreamingDeviceService {
            cancelled_observed: Arc::clone(&cancelled_observed),
        };
        let req = JobRequest {
            ipa_path: ipa,
            target_udid: Some("00008130-001234567890001E".to_owned()),
            install_on_local_mac: false,
            signing_mode: SigningMode::AppleIdSideload,
            export_path: None,
            export_signed: false,
            apple_id: None, // triggers immediate AppleSessionExpired
            team_id: None,
            refresh: None,
            p12_path: None,
            p12_password: None,
            reuse_development_p12: false,
            mobileprovision_path: None,
            custom_entitlements_path: None,
            recipe: PatchRecipe::default(),
            auto_refresh: false,
            ignore_preflight_errors: true,
            dynamic_upload: true,
            upload_chunk_mb: 1,
        };
        let cb: StageCallback = Arc::new(|_| {});
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_dynamic_apple_id_install(
                &req,
                "fixture-device",
                &app,
                &analyze_app_bundle(&app, true).unwrap(),
                None,
                &store,
                &svc,
                &cb,
                &CancellationToken::new(),
            ),
        )
        .await
        .expect("dynamic upload must not hang when auth fails")
        .unwrap_err();

        assert_eq!(err.code, ErrorCode::AppleSessionExpired);
        assert!(cancelled_observed.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&base);
    }
}
