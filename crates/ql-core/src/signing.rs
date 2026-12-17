//! Team selection, stable bundle identifiers and provisioning.
use super::*;

pub(super) fn team_scoped_bundle_id(bundle_id: &str, team_id: &str) -> String {
    let suffix = format!(".{team_id}");
    if bundle_id.ends_with(&suffix) {
        bundle_id.to_owned()
    } else {
        format!("{bundle_id}{suffix}")
    }
}

pub(super) fn prepare_apple_id_bundle(
    app_dir: &Path,
    team_id: &str,
    has_custom_bundle_id: bool,
) -> Result<PreflightReport, QlError> {
    let report = analyze_app_bundle(app_dir, true)?;
    if has_custom_bundle_id {
        return Ok(report);
    }

    let scoped = team_scoped_bundle_id(&report.bundle_id, team_id);
    if scoped.eq_ignore_ascii_case(&report.bundle_id) {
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

pub(super) fn prepare_update(
    app_dir: &Path,
    team_id: &str,
    custom: bool,
    previous: Option<&Installation>,
) -> Result<PreflightReport, QlError> {
    if let Some(old) = previous {
        apply_patch_recipe(
            app_dir,
            &PatchRecipe {
                custom_bundle_id: Some(old.signed_bundle_id.clone()),
                ..Default::default()
            },
        )?;
        ql_ipa::restore_extension_ids(app_dir, &old.extensions)?;
    }
    prepare_apple_id_bundle(app_dir, team_id, previous.is_some() || custom)
}

pub(super) fn select_team<'a>(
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

pub(super) fn extension_ids(report: &PreflightReport) -> BTreeMap<String, String> {
    report
        .plugins
        .iter()
        .map(|plugin| (plugin.relative_path.clone(), plugin.bundle_id.clone()))
        .collect()
}

/// Explicitly requested App Groups for one extension. Refreshes request none,
/// and extensions without App Groups in their original signature get none.
pub(super) fn extension_groups<'a>(
    requested: &'a [String],
    plugin: &ql_ipa::PluginInfo,
) -> &'a [String] {
    if plugin.app_groups.is_empty() {
        &[]
    } else {
        requested
    }
}

pub(super) fn imported_key_account(apple_id: &str, team_id: &str, fingerprint: &str) -> String {
    format!("imported-devkey:{apple_id}:{team_id}:{fingerprint}")
}

fn signing_key_for_job(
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
        let norm_id = normalize_apple_id(apple_id);
        let key = secrets
            .get_secret(KEYCHAIN_SERVICE, &imported_key_account(&norm_id, team_id, fingerprint))?
            .or(secrets.get_secret(KEYCHAIN_SERVICE, &imported_key_account(apple_id, team_id, fingerprint))?)
            .ok_or_else(|| QlError::new(ErrorCode::AppleSigningIdentityChanged,
                "The original imported development key is unavailable. Reinstall with the same P12 key to resume Auto-Refresh.", false))?;
        return Ok((key, Some(fingerprint.clone())));
    }
    if req.reuse_development_p12
        && let Some(path) = req.p12_path.clone()
    {
        let password = req
            .p12_password
            .clone()
            .unwrap_or_else(|| SecretString::new(String::new()));
        let key = {
            let bytes = std::fs::read(path).map_err(|error| {
                QlError::new(
                    ErrorCode::ConfigInvalid,
                    format!("Failed reading .p12 certificate: {error}"),
                    false,
                )
            })?;
            ql_sign::development_key_from_p12(&bytes, &password)?
        };
        let digest = Sha256::digest(key.expose().as_bytes());
        let mut fingerprint = String::with_capacity(digest.len() * 2);
        for byte in digest.as_slice() {
            use std::fmt::Write as _;
            let _ = write!(fingerprint, "{byte:02x}");
        }
        return Ok((key, Some(fingerprint)));
    }
    let norm_id = normalize_apple_id(apple_id);
    let account = format!("devkey:{norm_id}:{team_id}");
    let legacy_account = format!("devkey:{apple_id}:{team_id}");
    let key = if let Some(key) = secrets.get_secret(KEYCHAIN_SERVICE, &account)? {
        key
    } else if norm_id != apple_id
        && let Some(legacy_key) = secrets.get_secret(KEYCHAIN_SERVICE, &legacy_account)?
    {
        secrets.set_secret(KEYCHAIN_SERVICE, &account, &legacy_key)?;
        legacy_key
    } else {
        let candidate = generate_development_key()?;
        secrets.get_or_insert_secret(KEYCHAIN_SERVICE, &account, candidate)?
    };
    Ok((key, None))
}

pub(super) async fn authenticate_and_sign_apple_id(
    req: &JobRequest,
    app_dir: &Path,
    report: &ql_ipa::PreflightReport,
    custom_ent: Option<String>,
    store: &StateStore,
    on_progress: &StageCallback,
    cancel: &CancellationToken,
) -> Result<Option<ManagedAppRecord>, QlError> {
    ql_apple::groups::validate(&req.recipe.app_groups)?;
    let apple_id = req.apple_id.as_deref().ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleSessionExpired,
            "Please sign in with an Apple ID first (click + next to Apple ID).",
            false,
        )
    })?;
    let apple_id_owned = apple_id.to_owned();
    let (secrets, session) = tokio::task::spawn_blocking(move || {
        let secrets = LocalVaultSecretStore::default_location()?;
        let session = load_apple_session(&secrets, &apple_id_owned)?;
        Ok::<_, QlError>((secrets, session))
    })
    .await
    .map_err(join_err)??;
    let normalized_apple_id = normalize_apple_id(apple_id);

    on_progress(StageProgress {
        stage: "authenticating".to_owned(),
        percent: 40,
        message: "Connecting to Apple Developer Services".to_owned(),
        terminal: false,
    });

    let settings: AppSettings = store.get_setting("app_settings")?.unwrap_or_default();
    let origin = ql_apple::AnisetteOrigin::advertised(&session.client_info, &session.user_agent);
    let (hdrs, dev) = developer_context(store, &settings, session).await?;
    let teams = dev.list_teams(&hdrs).await?;
    let team = select_team(&teams, req.team_id.as_deref())?;
    let previous = if req.signing_mode == SigningMode::AppleIdSideload && !req.install_on_local_mac
    {
        identity::resolve_update(
            store,
            req.target_udid.as_deref().unwrap_or_default(),
            &report.bundle_id,
            &team.team_id,
            req.recipe.custom_bundle_id.as_deref(),
        )?
    } else {
        None
    };
    let dir = app_dir.to_owned();
    let team_id = team.team_id.clone();
    let custom = req.recipe.custom_bundle_id.is_some();
    let (post_patch, previous) = tokio::task::spawn_blocking(move || {
        prepare_update(&dir, &team_id, custom, previous.as_ref()).map(|report| (report, previous))
    })
    .await
    .map_err(join_err)??;
    let signed_bundle_id = post_patch.bundle_id.clone();
    let extensions = extension_ids(&post_patch);
    let mut seen = std::collections::HashSet::new();
    if extensions.values().any(|id| {
        id.is_empty()
            || id.eq_ignore_ascii_case(&signed_bundle_id)
            || !seen.insert(id.to_ascii_lowercase())
    }) {
        return Err(QlError::new(
            ErrorCode::AppleSigningIdentityChanged,
            "Invalid or duplicate extension Bundle ID. Review the selected extensions.",
            false,
        ));
    }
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
    let key_request = req.clone();
    let account = apple_id.to_owned();
    let key_team = team.team_id.clone();
    let (secrets, (signing_key, imported_key)) = tokio::task::spawn_blocking(move || {
        signing_key_for_job(&key_request, &secrets, &account, &key_team).map(|pair| (secrets, pair))
    })
    .await
    .map_err(join_err)??;
    let issued = dev
        .issue_development_certificate(&team.team_id, &signing_key, imported_key.is_none(), &hdrs)
        .await?;
    if req.reuse_development_p12
        && let Some(fingerprint) = &imported_key
    {
        let key_account = imported_key_account(&normalized_apple_id, &team.team_id, fingerprint);
        let key = issued.private_key_pem.clone();
        tokio::task::spawn_blocking(move || {
            secrets.set_secret(KEYCHAIN_SERVICE, &key_account, &key)
        })
        .await
        .map_err(join_err)??;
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

    // Only an explicit foreground request can change group membership.
    let groups = if req.refresh.is_none() {
        req.recipe.app_groups.as_slice()
    } else {
        &[]
    };
    let main_prof = dev
        .ensure_app_id_and_profile(
            &team.team_id,
            &post_patch.display_name,
            &signed_bundle_id,
            &hdrs,
            groups,
        )
        .await?;

    let mut remaining_app_ids = main_prof.remaining_app_ids;
    let mut plugin_profiles: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut grouped_plugins = Vec::new();
    for plugin in &post_patch.plugins {
        if cancel.is_cancelled() {
            return Err(QlError::new(
                ErrorCode::JobCancelled,
                "job cancelled",
                false,
            ));
        }
        if !plugin.bundle_id.is_empty() {
            // Requested groups also go to extensions whose original signature used
            // App Groups, so the app and its extensions share the same containers.
            let plugin_groups = extension_groups(groups, plugin);
            if !plugin_groups.is_empty() {
                grouped_plugins.push(plugin.relative_path.clone());
            }
            let p_prof = dev
                .ensure_app_id_and_profile(
                    &team.team_id,
                    &plugin.name,
                    &plugin.bundle_id,
                    &hdrs,
                    plugin_groups,
                )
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
    let requested_groups = req.recipe.app_groups.clone();
    let expiry = tokio::task::spawn_blocking(move || {
        if !requested_groups.is_empty() {
            let profile = ql_sign::provision::parse_verified_mobileprovision(&main_prof_bytes)?;
            ql_apple::groups::check_grant(profile.entitlements_xml.as_deref(), &requested_groups)?;
            for path in &grouped_plugins {
                let bytes = plugin_profiles.get(path).ok_or_else(|| {
                    QlError::new(ErrorCode::Internal, "Missing extension profile", false)
                })?;
                let profile = ql_sign::provision::parse_verified_mobileprovision(bytes)?;
                ql_apple::groups::check_grant(
                    profile.entitlements_xml.as_deref(),
                    &requested_groups,
                )?;
            }
        }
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

    // Keep the last count Apple reported when this response carried none.
    let (cached_app_ids_remaining, cached_at) = match remaining_app_ids {
        Some(remaining) => (Some(remaining), Some(Utc::now())),
        None if team.is_paid => (None, Some(Utc::now())),
        None => store
            .list_accounts()
            .ok()
            .and_then(|accounts| {
                accounts
                    .into_iter()
                    .find(|account| account.apple_id == normalized_apple_id)
            })
            .map_or((None, Some(Utc::now())), |account| {
                (account.cached_app_ids_remaining, account.cached_at)
            }),
    };
    let _ = store.upsert_account(&AccountRecord {
        apple_id: normalized_apple_id.clone(),
        team_id: Some(team.team_id.clone()),
        team_name: Some(team.name.clone()),
        is_paid: team.is_paid,
        anisette_origin: origin.as_str().to_owned(),
        cached_app_ids_remaining,
        cached_at,
    });

    let local_udid = local_mac::local_mac_udid();
    if !req.install_on_local_mac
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
            apple_id: normalized_apple_id,
            team_id: team.team_id.clone(),
            original_bundle_id: previous
                .map_or_else(|| report.bundle_id.clone(), |old| old.original_bundle_id),
            signed_bundle_id,
            app_name: post_patch.display_name,
            ipa_storage_path: req.ipa_path.display().to_string(),
            recipe_json,
            signing_mode: "apple_id_sideload".to_owned(),
            cert_expires_at: Some(issued.expires_at),
            profile_expires_at: expiry.ok_or_else(|| {
                QlError::new(ErrorCode::IpaInvalidPlist, "Missing verified expiry", false)
            })?,
            auto_refresh: true,
            last_refreshed_at: Some(Utc::now()),
            last_error: None,
            status: "active".to_owned(),
        }));
    }

    Ok(None)
}
