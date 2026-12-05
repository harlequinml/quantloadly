//! Scheduling and retries for already managed installations.

use super::*;
use chrono::{DateTime, Duration};

#[derive(Serialize, Deserialize)]
pub(super) struct RefreshRetry {
    pub(super) failures: u32,
    pub(super) retry_at: DateTime<Utc>,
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
    if !force_all && !settings.auto_refresh_enabled {
        return Ok(0);
    }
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
    for (idx, candidate) in candidates.into_iter().enumerate() {
        let Some((app, revision)) = store.managed_app_version(&candidate.id)? else {
            continue;
        };
        if app != candidate || !app.auto_refresh {
            continue;
        }
        if !force_all
            && store
                .get_setting::<AppSettings>("app_settings")?
                .is_some_and(|current| !current.auto_refresh_enabled)
        {
            break;
        }
        if paused_accounts.contains(&app.apple_id.to_ascii_lowercase()) {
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
        if !ipa_path.exists() {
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

        let status = match error.code {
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
            | ErrorCode::IpaPathTraversalBlocked
            | ErrorCode::AppleSigningIdentityChanged => "fatal_error",
            _ => "active",
        };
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

    on_progress(StageProgress {
        stage: if refreshed == total {
            "completed"
        } else {
            "refresh_incomplete"
        }
        .to_owned(),
        percent: 100,
        message: format!("Auto-Refresh finished ({refreshed}/{total} app(s) refreshed)"),
        terminal: true,
    });
    Ok(refreshed)
}
