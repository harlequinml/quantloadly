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

pub(super) fn imported_key_account(apple_id: &str, team_id: &str, fingerprint: &str) -> String {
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

pub(super) async fn authenticate_and_sign_apple_id(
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
    let post_patch = prepare_update(
        app_dir,
        &team.team_id,
        req.recipe.custom_bundle_id.is_some(),
        previous.as_ref(),
    )?;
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
    let expiry = tokio::task::spawn_blocking(move || {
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
            apple_id: apple_id.to_owned(),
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
