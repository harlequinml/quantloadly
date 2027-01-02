//! Scheduling and retries for already managed installations.

use super::*;
use chrono::{DateTime, Duration};

#[derive(Serialize, Deserialize)]
pub(super) struct RefreshRetry {
    pub(super) failures: u32,
    pub(super) retry_at: DateTime<Utc>,
}

/// How a failed refresh is recorded: `needs_reauth` pauses the account until
/// the user signs in again, `fatal_error` waits until the user retries, and
/// `active` schedules a bounded retry.
pub(super) fn refresh_failure_status(error: &QlError) -> &'static str {
    match error.code {
        // An unreadable vault lost the saved session; after recovery the user
        // signs in again, which resumes these apps.
        ErrorCode::AppleSessionExpired
        | ErrorCode::AppleInvalidCredentials
        | ErrorCode::AppleTwoFactorFailed
        | ErrorCode::AppleAccountLocked
        | ErrorCode::AppleClientInfoMismatch
        | ErrorCode::AppleTokenPlatformRejected
        | ErrorCode::VaultUnreadable => "needs_reauth",
        ErrorCode::IpaCorruptArchive
        | ErrorCode::IpaInvalidPlist
        | ErrorCode::IpaUnsupportedBundle
        | ErrorCode::IpaEncryptedBinary
        | ErrorCode::IpaPathTraversalBlocked
        | ErrorCode::SigningCertificateInvalid
        | ErrorCode::SigningProfileInvalid
        | ErrorCode::AppleSigningIdentityChanged => "fatal_error",
        // The user or time clears these without touching the saved app, and
        // nothing tells the scheduler when that happens. Keep checking.
        ErrorCode::DeviceUntrusted
        | ErrorCode::DeviceDeveloperModeDisabled
        | ErrorCode::DeviceInsufficientStorage
        | ErrorCode::AppleActiveAppLimitReached
        | ErrorCode::AppleAppIdLimitReached
        | ErrorCode::RemoteAnisetteConsentRequired
        | ErrorCode::AppleSignInPaused
        | ErrorCode::EnvAnisetteUnavailable
        | ErrorCode::EnvClockSkew
        | ErrorCode::EnvOffline
        | ErrorCode::EnvKeychainLocked => "active",
        _ if !error.retryable => "fatal_error",
        _ => "active",
    }
}

pub(super) fn retry_key(id: &str) -> String {
    format!("refresh_retry:{id}")
}

fn next_refresh_retry(
    store: &StateStore,
    id: &str,
    now: DateTime<Utc>,
) -> Result<RefreshRetry, QlError> {
    let key = retry_key(id);
    let failures = store
        .get_setting::<RefreshRetry>(&key)?
        .map_or(1, |retry| retry.failures.saturating_add(1));
    let delay_minutes = 5 * (1i64 << (failures - 1).min(7));
    Ok(RefreshRetry {
        failures,
        retry_at: now + Duration::minutes(delay_minutes),
    })
}

#[cfg(test)]
pub(super) fn record_refresh_retry(
    store: &StateStore,
    id: &str,
    now: DateTime<Utc>,
) -> Result<(), QlError> {
    store.set_setting(&retry_key(id), &next_refresh_retry(store, id, now)?)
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
        let apps = store.refresh_candidates()?;
        let local_udid = local_mac::local_mac_udid();
        let threshold = Duration::try_hours(window_hours.max(1))
            .and_then(|window| now.checked_add_signed(window))
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let min_cooldown = now.checked_sub_signed(Duration::hours(12));

        let eligible = apps.into_iter().filter(|app| {
            if local_udid
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&app.device_udid))
            {
                return false;
            }
            if let Some(last) = app.last_refreshed_at
                && min_cooldown.is_none_or(|cutoff| last > cutoff)
            {
                return false;
            }
            app.expires_at() <= threshold
        });
        let mut due = Vec::new();
        for app in eligible {
            if store.install_pending(&app)? {
                continue;
            }
            match store.get_setting::<RefreshRetry>(&retry_key(&app.id)) {
                // Preserve damaged retry metadata and isolate it to this app.
                Err(err) if err.code == ErrorCode::ConfigInvalid => continue,
                Err(err) => return Err(err),
                Ok(Some(retry)) if retry.retry_at > now => continue,
                _ => due.push(app),
            }
        }
        Ok(due)
    }
}

/// One snapshot for admission, progress and execution. Recheck revisions before writing.
pub struct RefreshPlan {
    pub candidates: Vec<ManagedAppRecord>,
    pub disconnected: usize,
    force_all: bool,
}
/// What one run did with one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefreshedApp {
    pub id: String,
    pub name: String,
    /// `None` when the app was refreshed.
    pub error_code: Option<ErrorCode>,
}

#[derive(Default, Debug, Serialize)]
pub struct RefreshSummary {
    pub refreshed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub apps: Vec<RefreshedApp>,
}
impl RefreshSummary {
    fn record(&mut self, app: &ManagedAppRecord, error_code: Option<ErrorCode>) {
        match error_code {
            Some(_) => self.failed += 1,
            None => self.refreshed += 1,
        }
        self.apps.push(RefreshedApp {
            id: app.id.clone(),
            name: app.app_name.clone(),
            error_code,
        });
    }

    pub fn message(&self) -> String {
        format!(
            "Refreshed {} · Failed {} · Skipped {}",
            self.refreshed, self.failed, self.skipped
        )
    }
}

/// A forced plan for one app also retries it after a `fatal_error`: the user asked
/// for exactly this app. Forcing every app leaves stopped ones alone.
pub async fn plan_refresh(
    store: &StateStore,
    settings: &AppSettings,
    device_svc: &dyn DeviceService,
    force_all: bool,
    app_id: Option<&str>,
) -> Result<RefreshPlan, QlError> {
    let mut plan = RefreshPlan {
        candidates: vec![],
        disconnected: 0,
        force_all,
    };
    if !force_all && !settings.auto_refresh_enabled {
        return Ok(plan);
    }
    let local_udid = local_mac::local_mac_udid();
    let raw_candidates: Vec<ManagedAppRecord> = if force_all {
        let stopped = match app_id {
            Some(id) => store
                .managed_app(id)?
                .filter(|app| app.auto_refresh && app.status == "fatal_error"),
            None => None,
        };
        store
            .refresh_candidates()?
            .into_iter()
            .chain(stopped)
            .filter(|a| {
                !local_udid
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&a.device_udid))
            })
            .collect()
    } else {
        AutoRefreshScheduler::apps_due_for_refresh(
            store,
            Utc::now(),
            settings.refresh_window_hours,
        )?
    };

    for app in raw_candidates {
        if app_id.is_none_or(|id| app.id == id) && !store.install_pending(&app)? {
            plan.candidates.push(app);
        }
    }
    if !plan.candidates.is_empty() {
        let connected = device_svc.list_devices().await?;
        let count = plan.candidates.len();
        plan.candidates
            .retain(|app| connected.iter().any(|d| d.udid == app.device_udid));
        plan.disconnected = count - plan.candidates.len();
    }
    Ok(plan)
}

pub async fn refresh_due_apps(
    store: &StateStore,
    settings: &AppSettings,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
    force_all: bool,
) -> Result<usize, QlError> {
    let plan = plan_refresh(store, settings, device_svc, force_all, None).await?;
    Ok(
        execute_refresh(store, settings, device_svc, on_progress, cancel, plan)
            .await?
            .refreshed,
    )
}

pub async fn execute_refresh(
    store: &StateStore,
    settings: &AppSettings,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
    plan: RefreshPlan,
) -> Result<RefreshSummary, QlError> {
    let RefreshPlan {
        candidates,
        disconnected,
        force_all,
    } = plan;
    let total = candidates.len();
    let mut summary = RefreshSummary {
        skipped: disconnected,
        ..Default::default()
    };
    if total == 0 {
        return Ok(summary);
    }
    let _guard = store.try_refresh_guard()?.ok_or_else(|| {
        QlError::new(
            ErrorCode::DeviceBusy,
            "Auto-Refresh is already running.",
            true,
        )
    })?;
    let mut paused_accounts = std::collections::HashSet::new();
    for (idx, candidate) in candidates.into_iter().enumerate() {
        let Some((app, revision)) = store.managed_app_version(&candidate.id)? else {
            continue;
        };
        if app != candidate || !app.auto_refresh || store.install_pending(&app)? {
            continue;
        }
        if !force_all
            && store
                .get_setting::<AppSettings>("app_settings")?
                .is_some_and(|current| !current.auto_refresh_enabled)
        {
            break;
        }
        if paused_accounts.contains(&normalize_apple_id(&app.apple_id)) {
            summary.record(&app, Some(ErrorCode::AppleSessionExpired));
            store.set_refresh_failure(
                &app.id,
                &revision,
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
        if !ipa_path.is_file() {
            summary.record(&app, Some(ErrorCode::ConfigInvalid));
            let msg = format!("IPA file missing for Auto-Refresh: {}", ipa_path.display());
            store.set_refresh_failure(&app.id, &revision, "fatal_error", &msg)?;
            on_progress(StageProgress {
                stage: "refreshing".to_owned(),
                percent: ((idx * 100) / total) as u8,
                message: msg,
                terminal: false,
            });
            continue;
        }

        let saved: SavedRecipe = match serde_json::from_str(&app.recipe_json) {
            Ok(recipe) => recipe,
            Err(_) => {
                summary.record(&app, Some(ErrorCode::ConfigInvalid));
                store.set_refresh_failure(
                    &app.id,
                    &revision,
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
            team_id: Some(app.team_id.clone()),
            refresh: Some(RefreshIdentity {
                app: app.clone(),
                revision: revision.clone(),
                extensions: saved.extension_ids,
                cached_inputs: saved.cached_inputs,
                imported_key: saved.imported_key,
            }),
            p12_path: None,
            p12_password: None,
            reuse_development_p12: false,
            mobileprovision_path: None,
            plugin_profiles: Default::default(),
            expected_source_id: None,
            custom_entitlements_path: saved.custom_entitlements_path,
            recipe: saved.recipe,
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

        let error = match run_sideload_job(req, store, device_svc, inner_cb, cancel.clone()).await {
            Ok(SideloadOutcome::Installed) => {
                summary.record(&app, None);
                if idx + 1 < total {
                    // Leave the installation stage, so that stopping before the next
                    // app does not report this finished one as uncertain.
                    on_progress(StageProgress {
                        stage: "connecting".to_owned(),
                        percent: (((idx + 1) * 100) / total) as u8,
                        message: format!("Auto-Refresh finished {}", app.app_name),
                        terminal: false,
                    });
                }
                continue;
            }
            Ok(SideloadOutcome::InstalledWithoutRefresh(error)) => error,
            Err(error) => error,
            Ok(_) => {
                return Err(QlError::new(
                    ErrorCode::Internal,
                    "Unexpected Auto-Refresh result",
                    false,
                ));
            }
        };
        if error.code == ErrorCode::JobCancelled {
            return Err(error);
        }

        summary.record(&app, Some(error.code));
        let status = refresh_failure_status(&error);
        if status == "needs_reauth" {
            paused_accounts.insert(normalize_apple_id(&app.apple_id));
        }
        if store.set_refresh_failure(&app.id, &revision, status, &error.message)?
            && status == "active"
        {
            match next_refresh_retry(store, &app.id, Utc::now()) {
                Ok(retry) => store.save_refresh_retry_if_current(&app.id, &revision, &retry)?,
                Err(err) if err.code == ErrorCode::ConfigInvalid => {}
                Err(err) => return Err(err),
            }
        }
        on_progress(StageProgress {
            stage: "refreshing".to_owned(),
            percent: ((idx * 100) / total) as u8,
            message: format!(
                "Auto-Refresh failed for {}: {}",
                app.app_name, error.message
            ),
            terminal: false,
        });
    }

    summary.skipped += total - summary.refreshed - summary.failed;
    on_progress(StageProgress {
        stage: if summary.refreshed == total && disconnected == 0 {
            "completed"
        } else {
            "refresh_incomplete"
        }
        .to_owned(),
        percent: 100,
        message: summary.message(),
        terminal: true,
    });
    Ok(summary)
}

/// Human-visible schedule uses the same thresholds and retry state as the scheduler.
pub fn next_refresh(
    store: &StateStore,
    app: &ManagedAppRecord,
    settings: &AppSettings,
) -> Result<Option<DateTime<Utc>>, QlError> {
    next_refresh_for_inventory(store, app, settings, store.install_pending(app)?)
}

/// Use the same pending state for both the schedule and the displayed status.
pub fn next_refresh_for_inventory(
    store: &StateStore,
    app: &ManagedAppRecord,
    settings: &AppSettings,
    pending: bool,
) -> Result<Option<DateTime<Utc>>, QlError> {
    if !app.auto_refresh || app.status != "active" || !settings.auto_refresh_enabled || pending {
        return Ok(None);
    }
    let now = Utc::now();
    let last = app.last_refreshed_at;
    let threshold = Duration::try_hours(settings.refresh_window_hours.max(1))
        .and_then(|h| app.expires_at().checked_sub_signed(h))
        .unwrap_or(now);
    let planned = last
        .and_then(|t| t.checked_add_signed(Duration::hours(12)))
        .map_or(threshold, |cooldown| threshold.max(cooldown));
    Ok(Some(
        store
            .get_setting::<RefreshRetry>(&retry_key(&app.id))?
            .map_or(planned, |r| planned.max(r.retry_at)),
    ))
}
