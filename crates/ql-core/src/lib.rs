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

mod identity;
use identity::InstallJournal;
use ql_store::Installation;
pub use ql_store::from_managed;
mod managed;
mod refresh;
use managed::{SavedRecipe, StagedInputs, cleanup_managed_files, pin_cached_inputs};
pub use managed::{cached_bytes, remove_managed_app, sweep_managed_inputs};
pub use refresh::{
    AutoRefreshScheduler, RefreshPlan, RefreshSummary, execute_refresh, next_refresh, plan_refresh,
    refresh_due_apps,
};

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

/// Starts Apple ID login via GrandSlam SRP-6a.
pub async fn start_apple_login(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
    password: &SecretString,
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
    #[serde(default)]
    pub notifications_enabled: bool,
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
            notifications_enabled: false,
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
    #[serde(default)]
    pub plugin_profiles: BTreeMap<String, PathBuf>,
    #[serde(default)]
    pub expected_source_id: Option<String>,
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
    pub fn signed_install(ipa_path: PathBuf, target: String, upload_chunk_mb: usize) -> Self {
        Self {
            ipa_path,
            target_udid: Some(target),
            install_on_local_mac: false,
            signing_mode: SigningMode::NormalInstall,
            export_path: None,
            export_signed: false,
            apple_id: None,
            team_id: None,
            refresh: None,
            p12_path: None,
            p12_password: None,
            reuse_development_p12: false,
            mobileprovision_path: None,
            plugin_profiles: Default::default(),
            expected_source_id: None,
            custom_entitlements_path: None,
            recipe: Default::default(),
            auto_refresh: false,
            ignore_preflight_errors: false,
            dynamic_upload: false,
            upload_chunk_mb,
        }
    }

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

mod signing;
use signing::*;
mod install;
pub use install::run_sideload_job;
#[cfg(test)]
use install::{finish_install, run_dynamic_apple_id_install};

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

    pub(super) fn sample_app(
        id: &str,
        expires_in_hours: i64,
        status: &str,
        auto: bool,
    ) -> ManagedAppRecord {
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
            plugin_profiles: Default::default(),
            expected_source_id: None,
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
                &mut InstallJournal::default(),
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
