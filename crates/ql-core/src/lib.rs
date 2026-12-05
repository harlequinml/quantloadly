//! Core orchestration: settings, 6-stage sideload pipeline, and background auto-refresh scheduler.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use chrono::{DateTime, Duration, Utc};
use ql_anisette::{
    AnisetteHeaders, AnisetteMode, AnisetteV3State, DEFAULT_REMOTE_SERVERS, RemoteClientInfo,
    RemoteV3AnisetteProvider,
};
use ql_apple::developer::{DeveloperClient, generate_development_key};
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
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const KEYCHAIN_SERVICE: &str = "com.quantloadly.app";

/// Removes login material before deleting the local account record.
pub fn remove_account(store: &StateStore, apple_id: &str) -> Result<(), QlError> {
    remove_account_with_vault(store, &LocalVaultSecretStore::default_location()?, apple_id)
}

fn remove_account_with_vault(
    store: &StateStore,
    vault: &LocalVaultSecretStore,
    apple_id: &str,
) -> Result<(), QlError> {
    vault.delete_matching(KEYCHAIN_SERVICE, |account| {
        account
            .strip_prefix("session:")
            .or_else(|| account.strip_prefix("pw:"))
            .or_else(|| {
                account
                    .strip_prefix("devkey:")
                    .and_then(|key| key.rsplit_once(':').map(|(id, _)| id))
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
        let servers = match settings.anisette_mode {
            AnisetteMode::Sidestore => vec![
                "https://new.ani.sidestore.io".to_owned(),
                "https://ani.sidestore.io".to_owned(),
            ],
            AnisetteMode::Jkcoxson => vec!["https://mac-ani.jkcoxson.com".to_owned()],
            AnisetteMode::Iloader => vec!["https://ani.iloader.app".to_owned()],
            AnisetteMode::Auto => {
                if settings.remote_servers.is_empty() {
                    DEFAULT_REMOTE_SERVERS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect()
                } else {
                    settings.remote_servers.clone()
                }
            }
        };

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
    #[serde(default = "default_true")]
    pub remote_consent_accepted: bool,
    #[serde(default = "remote_consent_revision")]
    pub remote_consent_revision: u8,
    pub dynamic_upload: bool,
    pub upload_chunk_mb: usize,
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
    pub fn has_remote_consent(&self) -> bool {
        self.remote_consent_revision == 0
            || (self.remote_consent_accepted
                && self.remote_consent_revision == remote_consent_revision())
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
            refresh_window_hours: 48,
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

fn remote_consent_revision() -> u8 {
    1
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

/// A cache copy that is only referenced by a managed-app record once installation
/// succeeds. Until then its uniquely named file is unpublished side state.
struct StagedManagedIpa {
    path: PathBuf,
    keep: bool,
}

impl StagedManagedIpa {
    fn publish(mut self) {
        self.keep = true;
    }
}

impl Drop for StagedManagedIpa {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Copies the source IPA into a uniquely named cache file without replacing any
/// previous cache entry. The caller publishes the record only after the device
/// install succeeds.
fn stage_managed_ipa(app_id: &str, src_ipa: &Path) -> Option<(PathBuf, StagedManagedIpa)> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join("Library/Application Support/Quantloadly/ipas");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let key = sanitize_storage_key(app_id);
    let dest = dir.join(format!("{key}-{}.ipa", Uuid::new_v4().simple()));
    if src_ipa == dest {
        return None;
    }
    let mut source = std::fs::File::open(src_ipa).ok()?;
    let mut temporary = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&dest)
        .ok()?;
    let staged = StagedManagedIpa {
        path: dest.clone(),
        keep: false,
    };
    if std::io::copy(&mut source, &mut temporary).is_err() || temporary.sync_all().is_err() {
        return None;
    }
    drop(temporary);
    Some((dest, staged))
}

/// Deletes a cache file only when it is a regular file directly inside Quantloadly's
/// own cache directory. Symlinks and arbitrary user paths are never followed.
fn remove_owned_file(path: &Path, subdir: &str) {
    let Ok(support) = ql_store::app_support_dir() else {
        return;
    };
    let Ok(dir) = support.join(subdir).canonicalize() else {
        return;
    };
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !metadata.file_type().is_file() {
        return;
    }
    let Ok(canonical) = path.canonicalize() else {
        return;
    };
    if canonical.parent() == Some(dir.as_path()) {
        let _ = std::fs::remove_file(canonical);
    }
}

/// Removes cache and icon files owned by `record` when no surviving managed app
/// references them. Safe to call after the row was deleted or just replaced.
fn cleanup_managed_files(store: &StateStore, record: &ManagedAppRecord) {
    let Ok(apps) = store.list_managed_apps() else {
        return;
    };
    let ipa_path = Path::new(&record.ipa_storage_path);
    if !apps
        .iter()
        .any(|app| Path::new(&app.ipa_storage_path) == ipa_path)
    {
        remove_owned_file(ipa_path, "ipas");
    }
    if !apps.iter().any(|app| {
        app.original_bundle_id
            .eq_ignore_ascii_case(&record.original_bundle_id)
    }) {
        let icon = ql_store::app_support_dir().ok().map(|dir| {
            dir.join("icons").join(format!(
                "{}.png",
                sanitize_storage_key(&record.original_bundle_id)
            ))
        });
        if let Some(icon) = icon {
            remove_owned_file(&icon, "icons");
        }
    }
}

/// Deletes a managed-app row plus its retry marker and Quantloadly-owned files when
/// the last reference disappears. Repeating the call is a no-op.
pub fn remove_managed_app(store: &StateStore, id: &str) -> Result<(), QlError> {
    let Some(record) = store.managed_app(id)? else {
        return Ok(());
    };
    store.delete_managed_app(id)?;
    let _ = store.delete_setting(&retry_key(id));
    cleanup_managed_files(store, &record);
    Ok(())
}

struct PendingManagedApp {
    record: ManagedAppRecord,
    staged_ipa: Option<StagedManagedIpa>,
}

impl PendingManagedApp {
    fn commit(self, store: &StateStore) -> Result<(), QlError> {
        let previous = store.managed_app(&self.record.id)?;
        store.upsert_managed_app(&self.record)?;
        if let Some(staged) = self.staged_ipa {
            staged.publish();
        }
        if let Some(previous) = previous {
            cleanup_managed_files(store, &previous);
        }
        Ok(())
    }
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

async fn authenticate_and_sign_apple_id(
    req: &JobRequest,
    app_dir: &Path,
    report: &ql_ipa::PreflightReport,
    custom_ent: Option<String>,
    store: &StateStore,
    on_progress: &StageCallback,
    cancel: &CancellationToken,
) -> Result<Option<PendingManagedApp>, QlError> {
    let apple_id = req.apple_id.as_deref().ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleSessionExpired,
            "Please sign in with an Apple ID first (click + next to Apple ID).",
            false,
        )
    })?;
    let secrets = LocalVaultSecretStore::default_location()?;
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
    let session: AuthenticatedSession =
        serde_json::from_str(sess_secret.expose()).map_err(|e| {
            QlError::new(
                ErrorCode::AppleSessionExpired,
                format!("Stored Apple session invalid ({e}); please sign in again."),
                false,
            )
        })?;

    on_progress(StageProgress {
        stage: "authenticating".to_owned(),
        percent: 40,
        message: "Fetching Apple Development cert & provisioning profiles".to_owned(),
        terminal: false,
    });

    let settings: AppSettings = store.get_setting("app_settings")?.unwrap_or_default();
    let (anisette, _gs) = obtain_anisette_headers(store, &settings).await?;
    let mut hdrs = HeaderMap::new();
    anisette.insert_into_headers(&mut hdrs)?;

    let dev = DeveloperClient::new(session)?;
    let teams = dev.list_teams(&hdrs).await?;
    let team = teams.into_iter().next().ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            "No Apple Developer team found for this Apple ID",
            false,
        )
    })?;

    let install_target = if req.signing_mode == SigningMode::ExportIpa {
        None
    } else {
        req.target_udid.as_deref()
    };
    if let Some(udid) = install_target {
        dev.ensure_device_registered(&team.team_id, "Quantloadly iOS Device", udid, &hdrs)
            .await?;
    }

    let key_account = format!("devkey:{apple_id}:{}", team.team_id);
    let signing_key = if req.reuse_development_p12 {
        let path = req.p12_path.clone().ok_or_else(|| {
            QlError::new(
                ErrorCode::ConfigInvalid,
                "Choose a .p12 file in Settings first.",
                false,
            )
        })?;
        let password = SecretString::new(req.p12_password.clone().unwrap_or_default());
        tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(path).map_err(|err| {
                QlError::new(
                    ErrorCode::ConfigInvalid,
                    format!("Failed reading .p12 certificate: {err}"),
                    false,
                )
            })?;
            ql_sign::development_key_from_p12(&bytes, &password)
        })
        .await
        .map_err(join_err)??
    } else if let Some(key) = secrets.get_secret(KEYCHAIN_SERVICE, &key_account)? {
        key
    } else {
        let candidate = tokio::task::spawn_blocking(generate_development_key)
            .await
            .map_err(join_err)??;
        secrets.get_or_insert_secret(KEYCHAIN_SERVICE, &key_account, candidate)?
    };
    let issued = dev
        .issue_development_certificate(
            &team.team_id,
            &signing_key,
            !req.reuse_development_p12,
            &hdrs,
        )
        .await?;
    if req.reuse_development_p12 {
        secrets.set_secret(KEYCHAIN_SERVICE, &key_account, &issued.private_key_pem)?;
    }

    let post_patch = prepare_apple_id_bundle(
        app_dir,
        &team.team_id,
        req.recipe.custom_bundle_id.is_some(),
    )?;
    let signed_bundle_id = post_patch.bundle_id;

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
        let id_str = format!("{udid}:{signed_bundle_id}");
        persist_app_icon(&report.bundle_id, report.icon_base64.as_deref());
        let source_ipa = req.ipa_path.clone();
        let cache_id = id_str.clone();
        let staged = tokio::task::spawn_blocking(move || stage_managed_ipa(&cache_id, &source_ipa))
            .await
            .map_err(join_err)?;
        let (stored_ipa, staged_ipa) = match staged {
            Some((path, staged)) => (path, Some(staged)),
            None => (req.ipa_path.clone(), None),
        };
        return Ok(Some(PendingManagedApp {
            record: ManagedAppRecord {
                id: id_str,
                device_udid: udid.to_owned(),
                apple_id: apple_id.to_owned(),
                team_id: team.team_id,
                original_bundle_id: report.bundle_id.clone(),
                signed_bundle_id,
                app_name: post_patch.display_name,
                ipa_storage_path: stored_ipa.display().to_string(),
                recipe_json: serde_json::to_string(&req.recipe).unwrap_or_default(),
                signing_mode: "apple_id_sideload".to_owned(),
                cert_expires_at: Some(issued.expires_at),
                profile_expires_at: main_prof.expiration_date,
                auto_refresh: true,
                last_refreshed_at: Some(Utc::now()),
                last_error: None,
                status: "active".to_owned(),
            },
            staged_ipa,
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
) -> Result<(Option<PendingManagedApp>, bool), QlError> {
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

    let mut sign_res: Option<Option<PendingManagedApp>> = None;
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
    req: JobRequest,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
) -> Result<String, QlError> {
    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    if req.reuse_development_p12
        && (req.p12_path.is_none()
            || req.apple_id.is_none()
            || !(req.signing_mode == SigningMode::AppleIdSideload
                || (req.signing_mode == SigningMode::ExportIpa && req.export_signed)))
    {
        return Err(QlError::new(
            ErrorCode::ConfigInvalid,
            "Reusing a development certificate requires a .p12 file and Apple ID signing.",
            false,
        ));
    }

    // Fast path: Normal Install preserves original IPA bytes untouched
    if req.signing_mode == SigningMode::NormalInstall {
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
        return Ok("installed".to_owned());
    }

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
    let mut pending_managed_app: Option<PendingManagedApp> = None;
    let mut installed_dynamically = false;
    let should_sign = req.signing_mode != SigningMode::ExportIpa || req.export_signed;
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

        if let Some(p12_path) = &req.p12_path
            && !req.reuse_development_p12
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
        } else if req.signing_mode == SigningMode::AdHocSign
            || (req.signing_mode == SigningMode::ExportIpa && req.apple_id.is_none())
        {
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

    if cancel.is_cancelled() {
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
        let status_label = if !should_sign {
            "unsigned"
        } else if req.p12_path.is_some() {
            "certificate-signed"
        } else if req.apple_id.is_some() {
            "Apple ID-signed"
        } else {
            "ad-hoc-signed"
        };
        on_progress(StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: format!("Exported {status_label} IPA to {}", out_ipa.display()),
            terminal: true,
        });
        return Ok(out_ipa.display().to_string());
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
        return Ok(installed.display().to_string());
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

        device_svc
            .install_signed_ipa(udid, &staged_ipa, req.upload_chunk_mb, dev_cb, cancel)
            .await?;
    }

    let message = match pending_managed_app {
        Some(pending) => match pending.commit(store) {
            Ok(()) => "Installation complete".to_owned(),
            Err(err) => format!(
                "Installation complete, but failed to record managed-app state: {}",
                err.message
            ),
        },
        None => "Installation complete".to_owned(),
    };
    on_progress(StageProgress {
        stage: "completed".to_owned(),
        percent: 100,
        message,
        terminal: true,
    });
    Ok("installed".to_owned())
}

#[derive(Serialize, Deserialize)]
struct RefreshRetry {
    failures: u32,
    retry_at: DateTime<Utc>,
}

fn retry_key(id: &str) -> String {
    format!("refresh_retry:{id}")
}

fn record_refresh_retry(store: &StateStore, id: &str, now: DateTime<Utc>) -> Result<(), QlError> {
    let key = retry_key(id);
    let failures = store
        .get_setting::<RefreshRetry>(&key)?
        .map_or(1, |retry| retry.failures.saturating_add(1));
    let delay_minutes = 5 * (1i64 << (failures - 1).min(7));
    store.set_setting(
        &key,
        &RefreshRetry {
            failures,
            retry_at: now + Duration::minutes(delay_minutes),
        },
    )
}

/// Evaluates which managed apps are due for background auto-refresh (§8.1).
pub struct AutoRefreshScheduler;

impl AutoRefreshScheduler {
    /// Returns managed apps due for standard auto-refresh (`window_hours` before expiry, 12h cooldown).
    pub fn apps_due_for_refresh(
        store: &StateStore,
        now: DateTime<Utc>,
        window_hours: i64,
    ) -> Result<Vec<ManagedAppRecord>, QlError> {
        Self::apps_due_for_refresh_with_interval(store, now, window_hours, None)
    }

    /// Returns managed apps due for auto-refresh, supporting an explicit `interval_minutes`
    /// override (e.g. `Some(1)` for 1-minute live Auto-Refresh testing).
    /// Excludes Local Mac completely — Auto-Refresh only applies to iOS/iPadOS devices.
    pub fn apps_due_for_refresh_with_interval(
        store: &StateStore,
        now: DateTime<Utc>,
        window_hours: i64,
        interval_minutes: Option<i64>,
    ) -> Result<Vec<ManagedAppRecord>, QlError> {
        let apps = store.list_managed_apps()?;
        let local_udid = local_mac::local_mac_udid();
        let threshold = Duration::try_hours(window_hours.max(1))
            .and_then(|window| now.checked_add_signed(window))
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let min_cooldown = now.checked_sub_signed(Duration::hours(12));
        let interval_cutoff = interval_minutes.map(|mins| {
            Duration::try_minutes(mins.max(1)).and_then(|interval| now.checked_sub_signed(interval))
        });

        let eligible = apps.into_iter().filter(|app| {
            if !app.auto_refresh {
                return false;
            }
            if local_udid.as_deref() == Some(app.device_udid.as_str()) {
                return false;
            }
            if app.status == "needs_reauth" || app.status == "fatal_error" {
                return false;
            }
            if let Some(cutoff) = interval_cutoff {
                return app
                    .last_refreshed_at
                    .is_none_or(|last| cutoff.is_some_and(|cutoff| last <= cutoff));
            }
            if let Some(last) = app.last_refreshed_at
                && min_cooldown.is_none_or(|cutoff| last > cutoff)
            {
                return false;
            }
            let earliest_expiry = match app.cert_expires_at {
                Some(cert_exp) if cert_exp < app.profile_expires_at => cert_exp,
                _ => app.profile_expires_at,
            };
            earliest_expiry <= threshold
        });
        let mut due = Vec::new();
        for app in eligible {
            if store
                .get_setting::<RefreshRetry>(&retry_key(&app.id))?
                .is_none_or(|retry| retry.retry_at <= now)
            {
                due.push(app);
            }
        }
        Ok(due)
    }
}

/// Re-signs and reinstalls all due (or all auto-refresh when `force_all == true`) managed iOS apps
/// onto their currently connected iPhone/iPad. Local Mac is excluded, and if no target iPhone/iPad
/// is detected, returns `Ok(0)` without starting refresh.
pub async fn refresh_due_apps(
    store: &StateStore,
    settings: &AppSettings,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
    force_all: bool,
) -> Result<usize, QlError> {
    let Some(_refresh_guard) = store.try_refresh_guard()? else {
        return Ok(0);
    };
    let local_udid = local_mac::local_mac_udid();
    let raw_candidates: Vec<ManagedAppRecord> = if force_all {
        store
            .list_managed_apps()?
            .into_iter()
            .filter(|a| {
                a.auto_refresh
                    && a.status != "needs_reauth"
                    && a.status != "fatal_error"
                    && local_udid.as_deref() != Some(a.device_udid.as_str())
            })
            .collect()
    } else {
        AutoRefreshScheduler::apps_due_for_refresh_with_interval(
            store,
            Utc::now(),
            settings.refresh_window_hours,
            settings.refresh_interval_minutes,
        )?
    };

    if raw_candidates.is_empty() {
        return Ok(0);
    }

    let connected = device_svc.list_devices().await?;
    let candidates: Vec<ManagedAppRecord> = raw_candidates
        .into_iter()
        .filter(|app| connected.iter().any(|d| d.udid == app.device_udid))
        .collect();

    let total = candidates.len();
    if total == 0 {
        return Ok(0);
    }

    let mut refreshed = 0usize;

    let mut paused_accounts = std::collections::HashSet::new();
    for (idx, app) in candidates.into_iter().enumerate() {
        if paused_accounts.contains(&app.apple_id.to_ascii_lowercase()) {
            store.set_refresh_failure(
                &app.id,
                "needs_reauth",
                "Sign in again to resume Auto-Refresh",
            )?;
            continue;
        }
        if cancel.is_cancelled() {
            return Err(QlError::new(
                ErrorCode::JobCancelled,
                "auto-refresh cancelled",
                false,
            ));
        }

        let ipa_path = PathBuf::from(&app.ipa_storage_path);
        if !ipa_path.exists() {
            let msg = format!("IPA file missing for Auto-Refresh: {}", ipa_path.display());
            store.set_refresh_failure(&app.id, "fatal_error", &msg)?;
            on_progress(StageProgress {
                stage: "refreshing".to_owned(),
                percent: ((idx * 100) / total) as u8,
                message: msg,
                terminal: false,
            });
            continue;
        }

        let recipe: PatchRecipe = match serde_json::from_str(&app.recipe_json) {
            Ok(recipe) => recipe,
            Err(_) => {
                store.set_refresh_failure(
                    &app.id,
                    "fatal_error",
                    "Saved modification recipe is invalid",
                )?;
                continue;
            }
        };
        let req = JobRequest {
            ipa_path,
            target_udid: Some(app.device_udid.clone()),
            install_on_local_mac: false,
            signing_mode: SigningMode::AppleIdSideload,
            export_path: None,
            export_signed: false,
            apple_id: Some(app.apple_id.clone()),
            p12_path: None,
            p12_password: None,
            reuse_development_p12: false,
            mobileprovision_path: None,
            custom_entitlements_path: None,
            recipe,
            auto_refresh: true,
            ignore_preflight_errors: settings.ignore_preflight_errors,
            dynamic_upload: settings.dynamic_upload,
            upload_chunk_mb: settings.upload_chunk_mb,
        };

        let cb_outer = Arc::clone(&on_progress);
        let app_label = app.app_name.clone();
        let inner_cb: StageCallback = Arc::new(move |p| {
            cb_outer(StageProgress {
                stage: p.stage,
                percent: p.percent,
                message: format!("[Auto-Refresh {app_label}] {}", p.message),
                terminal: false,
            });
        });

        match run_sideload_job(req, store, device_svc, inner_cb, cancel.clone()).await {
            Ok(_) => {
                store.delete_setting(&retry_key(&app.id))?;
                refreshed += 1;
            }
            Err(err) => {
                if err.code == ErrorCode::JobCancelled {
                    return Err(err);
                }
                let status = match err.code {
                    ErrorCode::AppleSessionExpired
                    | ErrorCode::AppleInvalidCredentials
                    | ErrorCode::AppleTwoFactorFailed
                    | ErrorCode::AppleAccountLocked
                    | ErrorCode::AppleClientInfoMismatch
                    | ErrorCode::AppleTokenPlatformRejected => {
                        paused_accounts.insert(app.apple_id.to_ascii_lowercase());
                        "needs_reauth"
                    }
                    ErrorCode::IpaCorruptArchive
                    | ErrorCode::IpaInvalidPlist
                    | ErrorCode::IpaUnsupportedBundle
                    | ErrorCode::IpaEncryptedBinary
                    | ErrorCode::IpaPathTraversalBlocked => "fatal_error",
                    _ => {
                        record_refresh_retry(store, &app.id, Utc::now())?;
                        "active"
                    }
                };
                store.set_refresh_failure(&app.id, status, &err.message)?;
                on_progress(StageProgress {
                    stage: "refreshing".to_owned(),
                    percent: ((idx * 100) / total) as u8,
                    message: format!("Auto-Refresh failed for {}: {}", app.app_name, err.message),
                    terminal: false,
                });
            }
        }
    }

    on_progress(StageProgress {
        stage: "completed".to_owned(),
        percent: 100,
        message: format!("Auto-Refresh finished ({refreshed}/{total} app(s) refreshed)"),
        terminal: true,
    });
    Ok(refreshed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn remote_anisette_defaults_on_but_respects_an_explicit_opt_out() {
        let defaults = AppSettings::default();
        assert!(defaults.has_remote_consent());
        let mut saved = serde_json::to_value(defaults).unwrap();
        saved["remote_consent_accepted"] = false.into();
        let opted_out: AppSettings = serde_json::from_value(saved.clone()).unwrap();
        assert!(!opted_out.has_remote_consent());
        saved["remote_consent_revision"] = 0.into();
        let legacy_default: AppSettings = serde_json::from_value(saved).unwrap();
        assert!(legacy_default.has_remote_consent());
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
    fn removing_an_account_purges_its_material_and_preserves_other_accounts() {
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
        ];
        let preserved = "session:next@example.invalid";
        for key in removed.iter().map(String::as_str).chain([preserved]) {
            vault.set_secret(KEYCHAIN_SERVICE, key, &fixture).unwrap();
        }
        remove_account_with_vault(&store, &vault, account).unwrap();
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
        let pending = PendingManagedApp {
            record: new.clone(),
            staged_ipa: Some(StagedManagedIpa {
                path: new_path.clone(),
                keep: false,
            }),
        };
        assert!(pending.commit(&store).is_err());
        assert_eq!(store.managed_app("same-id").unwrap().unwrap(), old);
        assert!(old_path.exists());
        assert!(!new_path.exists(), "staged cache is discarded on failure");

        db.execute_batch("DROP TRIGGER deny_update").unwrap();
        std::fs::write(&new_path, b"new ipa").unwrap();
        let pending = PendingManagedApp {
            record: new.clone(),
            staged_ipa: Some(StagedManagedIpa {
                path: new_path.clone(),
                keep: false,
            }),
        };
        pending.commit(&store).unwrap();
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
            run_sideload_job(req, &store, &svc, cb, CancellationToken::new()),
        )
        .await
        .expect("dynamic upload must not hang when auth fails")
        .unwrap_err();

        assert_eq!(err.code, ErrorCode::AppleSessionExpired);
        assert!(cancelled_observed.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&base);
    }
}
