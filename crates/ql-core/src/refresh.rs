//! Scheduling and retries for already managed installations.

use super::*;
use chrono::{DateTime, Duration};

#[derive(Serialize, Deserialize)]
pub(super) struct RefreshRetry {
    pub(super) failures: u32,
    pub(super) retry_at: DateTime<Utc>,
}

/// How a failed refresh is recorded: `needs_reauth` pauses the account until
/// the user signs in again, `fatal_error` waits for the user, and `active`
/// schedules a bounded retry.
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
            if app.status != "active" {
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
            app.expires_at() <= threshold
        });
        let mut due = Vec::new();
        for app in eligible {
            if store.install_pending(&app)? {
                continue;
            }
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

/// One snapshot for admission, progress and execution. Recheck revisions before writing.
pub struct RefreshPlan {
    pub candidates: Vec<ManagedAppRecord>,
    pub disconnected: usize,
    force_all: bool,
}
#[derive(Default, Debug, Serialize)]
pub struct RefreshSummary {
    pub refreshed: usize,
    pub failed: usize,
    pub skipped: usize,
}
impl RefreshSummary {
    pub fn message(&self) -> String {
        format!(
            "Refreshed {} · Failed {} · Skipped {}",
            self.refreshed, self.failed, self.skipped
        )
    }
}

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
        store
            .list_managed_apps()?
            .into_iter()
            .filter(|a| {
                a.auto_refresh
                    && a.status == "active"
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
    let mut refreshed = 0usize;
    let mut failed = 0usize;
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
            failed += 1;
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
            failed += 1;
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
                failed += 1;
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
                refreshed += 1;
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

        failed += 1;
        let status = refresh_failure_status(&error);
        if status == "needs_reauth" {
            paused_accounts.insert(app.apple_id.to_ascii_lowercase());
        }
        if store.set_refresh_failure(&app.id, &revision, status, &error.message)?
            && status == "active"
        {
            let retry = next_refresh_retry(store, &app.id, Utc::now())?;
            store.save_refresh_retry_if_current(&app.id, &revision, &retry)?;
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

    summary.refreshed = refreshed;
    summary.failed = failed;
    summary.skipped += total - refreshed - failed;
    on_progress(StageProgress {
        stage: if refreshed == total && disconnected == 0 {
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
    if !app.auto_refresh
        || app.status != "active"
        || !settings.auto_refresh_enabled
        || store.install_pending(app)?
    {
        return Ok(None);
    }
    let now = Utc::now();
    let last = app.last_refreshed_at;
    let planned = if let Some(minutes) = settings.refresh_interval_minutes {
        last.and_then(|t| t.checked_add_signed(Duration::try_minutes(minutes.max(1))?))
            .unwrap_or(now)
    } else {
        let threshold = Duration::try_hours(settings.refresh_window_hours.max(1))
            .and_then(|h| app.expires_at().checked_sub_signed(h))
            .unwrap_or(now);
        last.and_then(|t| t.checked_add_signed(Duration::hours(12)))
            .map_or(threshold, |cooldown| threshold.max(cooldown))
    };
    Ok(Some(
        store
            .get_setting::<RefreshRetry>(&retry_key(&app.id))?
            .map_or(planned, |r| planned.max(r.retry_at)),
    ))
}
