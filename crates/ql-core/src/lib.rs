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
use ql_apple::developer::{
    DeveloperClient, DeveloperTeam, DevelopmentCertificateInfo, IssuedCertificate,
    ProvisioningProfileResult, generate_development_key,
};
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
use sha2::{Digest, Sha256};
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
    AutoRefreshScheduler, RefreshPlan, RefreshSummary, RefreshedApp, execute_refresh, next_refresh,
    next_refresh_for_inventory, plan_refresh, refresh_due_apps,
};

const KEYCHAIN_SERVICE: &str = "com.quantloadly.app";

/// Normalizes an Apple ID email/identifier for storage and vault lookups.
#[must_use]
pub fn normalize_apple_id(apple_id: &str) -> String {
    apple_id.trim().to_ascii_lowercase()
}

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

mod authentication;
mod sign_in_guard;
pub use authentication::{
    complete_apple_2fa, finalize_authenticated_session, obtain_anisette_headers,
    request_apple_sms_2fa, start_apple_login,
};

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
    pub auto_refresh_enabled: bool,
    pub privacy_mode: bool,
    pub ignore_preflight_errors: bool,
    #[serde(default = "default_true")]
    pub show_menu_bar_icon: bool,
    #[serde(default)]
    pub notifications_enabled: bool,
    /// Announces how every background refresh ended.
    #[serde(default = "default_true")]
    pub refresh_results_enabled: bool,
    #[serde(default)]
    pub allow_custom_local_anisette: bool,
    #[serde(default)]
    pub custom_anisette_url: Option<String>,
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

    pub fn effective_anisette_servers(&self) -> Vec<String> {
        if self.allow_custom_local_anisette
            && let Some(url) = self
                .custom_anisette_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
        {
            return vec![url.to_owned()];
        }
        self.anisette_servers(self.anisette_mode)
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
            auto_refresh_enabled: true,
            privacy_mode: false,
            ignore_preflight_errors: false,
            show_menu_bar_icon: true,
            notifications_enabled: false,
            refresh_results_enabled: true,
            allow_custom_local_anisette: false,
            custom_anisette_url: None,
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
    #[serde(
        default,
        skip_serializing,
        deserialize_with = "deserialize_optional_secret"
    )]
    pub p12_password: Option<SecretString>,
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

fn deserialize_optional_secret<'de, D>(deserializer: D) -> Result<Option<SecretString>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.map(SecretString::new))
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

impl TempGuard {
    async fn cleanup(&mut self) {
        let paths = std::mem::take(&mut self.0);
        if !paths.is_empty() {
            let _ = tokio::task::spawn_blocking(move || remove_temp_paths(&paths)).await;
        }
    }
}

fn remove_temp_paths(paths: &[PathBuf]) {
    for p in paths {
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(p);
        } else if p.exists() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let paths = std::mem::take(&mut self.0);
        if paths.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || remove_temp_paths(&paths));
        } else {
            remove_temp_paths(&paths);
        }
    }
}

/// Inspect an IPA in a private temporary directory without blocking the async reactor.
pub async fn inspect_ipa(path: PathBuf, ignore: bool) -> Result<PreflightReport, QlError> {
    blocking(move || ql_ipa::archive::inspect_ipa(&path, ignore)).await
}

fn join_err(e: tokio::task::JoinError) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("worker task failed: {e}"),
        false,
    )
}

/// Runs file or cryptography work away from the async reactor.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, QlError> + Send + 'static,
) -> Result<T, QlError> {
    joined(tokio::task::spawn_blocking(work).await)
}

fn joined<T>(result: Result<Result<T, QlError>, tokio::task::JoinError>) -> Result<T, QlError> {
    result.map_err(join_err)?
}

fn ensure_not_cancelled(cancel: &CancellationToken) -> Result<(), QlError> {
    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }
    Ok(())
}

/// Reports a step of a job that is still running.
fn report_stage(
    on_progress: &StageCallback,
    stage: impl Into<String>,
    percent: u8,
    message: impl Into<String>,
) {
    on_progress(StageProgress {
        stage: stage.into(),
        percent,
        message: message.into(),
        terminal: false,
    });
}

/// Places the device's own percentage of a stage within the whole job.
fn overall_percent(stage: &str, percent: u8) -> u8 {
    let share = |of: u16| (u16::from(percent) * of / 100) as u8;
    let overall = match stage {
        "uploading" => 72 + share(16),
        "installing" => 89 + share(10),
        _ => percent,
    };
    overall.min(99)
}

/// Passes on what the device reports while it receives and installs a signed app.
fn device_progress(on_progress: &StageCallback) -> ql_device::ProgressCallback {
    let on_progress = Arc::clone(on_progress);
    Arc::new(move |progress: InstallProgress| {
        let percent = overall_percent(&progress.stage, progress.percent);
        report_stage(&on_progress, progress.stage, percent, progress.message);
    })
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
    let Ok(bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64) else {
        return;
    };
    let Ok(dir) = ql_store::app_support_dir().map(|dir| dir.join("icons")) else {
        return;
    };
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
            // A custom name also replaces its translations.
            || rel_str.ends_with(".lproj/InfoPlist.strings")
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
    let norm = normalize_apple_id(apple_id);
    let sess_secret = secrets
        .get_secret(KEYCHAIN_SERVICE, &format!("session:{norm}"))?
        .or(secrets.get_secret(KEYCHAIN_SERVICE, &format!("session:{apple_id}"))?)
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

#[cfg(test)]
use fake_apple::developer_context;

/// Tests use the version in `fake_apple`, which cannot reach Apple or an Anisette server.
#[cfg(not(test))]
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

async fn account_developer_context(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
) -> Result<(HeaderMap, DeveloperClient, String), QlError> {
    let normalized = normalize_apple_id(apple_id);
    let apple_id_owned = normalized.clone();
    let session = blocking(move || {
        load_apple_session(&LocalVaultSecretStore::default_location()?, &apple_id_owned)
    })
    .await?;
    let (headers, client) = developer_context(store, settings, session).await?;
    Ok((headers, client, normalized))
}

async fn resolve_team_id(
    store: &StateStore,
    client: &DeveloperClient,
    headers: &HeaderMap,
    normalized_apple_id: &str,
    requested_team_id: Option<&str>,
) -> Result<String, QlError> {
    if let Some(tid) = requested_team_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(tid.to_owned());
    }
    if let Ok(accounts) = store.list_accounts()
        && let Some(tid) = accounts
            .into_iter()
            .find(|a| a.apple_id.eq_ignore_ascii_case(normalized_apple_id))
            .and_then(|a| a.team_id)
            .filter(|s| !s.is_empty())
    {
        return Ok(tid);
    }
    client
        .list_teams(headers)
        .await?
        .into_iter()
        .next()
        .map(|team| team.team_id)
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                "No Apple Developer team is available for this account",
                false,
            )
        })
}

pub async fn list_developer_teams(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
) -> Result<Vec<DeveloperTeam>, QlError> {
    let (headers, client, _) = account_developer_context(store, settings, apple_id).await?;
    client.list_teams(&headers).await
}

pub async fn list_account_certificates(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
    team_id: Option<&str>,
) -> Result<Vec<DevelopmentCertificateInfo>, QlError> {
    let (headers, client, normalized) =
        account_developer_context(store, settings, apple_id).await?;
    let team = resolve_team_id(store, &client, &headers, &normalized, team_id).await?;
    client.list_development_certificates(&team, &headers).await
}

pub async fn revoke_account_certificate(
    store: &StateStore,
    settings: &AppSettings,
    apple_id: &str,
    team_id: Option<&str>,
    serial_number: &str,
) -> Result<(), QlError> {
    let (headers, client, normalized) =
        account_developer_context(store, settings, apple_id).await?;
    let team = resolve_team_id(store, &client, &headers, &normalized, team_id).await?;
    client
        .revoke_development_certificate(&team, serial_number, &headers)
        .await
}

mod signing;
use signing::*;
mod streaming;
use streaming::run_dynamic_apple_id_install;
mod install;
#[cfg(test)]
use install::finish_install;
pub use install::run_sideload_job;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod apple_id_tests;
#[cfg(test)]
mod fake_apple;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
