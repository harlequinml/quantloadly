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

/// Everything that signing one unpacked app needs.
pub(super) struct SigningJob<'a> {
    pub(super) req: &'a JobRequest,
    pub(super) app_dir: &'a Path,
    /// The app as it was before signing changed its identifiers.
    pub(super) report: &'a PreflightReport,
    pub(super) entitlements: Option<String>,
    pub(super) store: &'a StateStore,
    pub(super) on_progress: &'a StageCallback,
    pub(super) cancel: &'a CancellationToken,
}

/// The app with the identifiers that Apple will see.
struct ScopedApp {
    report: PreflightReport,
    extensions: BTreeMap<String, String>,
    previous: Option<Installation>,
}

struct Certificate {
    issued: IssuedCertificate,
    /// Fingerprint of a key that the user imported.
    imported_key: Option<String>,
}

struct Profiles {
    main: Vec<u8>,
    /// Extension profiles by path inside the app.
    plugins: BTreeMap<String, Vec<u8>>,
    /// Extensions whose profiles must grant the requested App Groups.
    grouped_plugins: Vec<String>,
    remaining_app_ids: Option<i64>,
}

/// Signs the app in place with a development certificate of the selected team. Returns the record
/// for Auto-Refresh, or nothing for an export or an installation on this Mac.
pub(super) async fn authenticate_and_sign_apple_id(
    job: &SigningJob<'_>,
) -> Result<Option<ManagedAppRecord>, QlError> {
    let SigningJob { req, store, .. } = *job;
    ql_apple::groups::validate(&req.recipe.app_groups)?;
    let apple_id = req.apple_id.as_deref().ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleSessionExpired,
            "Please sign in with an Apple ID first (click + next to Apple ID).",
            false,
        )
    })?;
    let apple_id_owned = apple_id.to_owned();
    let (secrets, session) = blocking(move || {
        let secrets = LocalVaultSecretStore::default_location()?;
        let session = load_apple_session(&secrets, &apple_id_owned)?;
        Ok((secrets, session))
    })
    .await?;

    report_stage(
        job.on_progress,
        "authenticating",
        40,
        "Connecting to Apple Developer Services",
    );
    let settings: AppSettings = store.get_setting("app_settings")?.unwrap_or_default();
    let origin = ql_apple::AnisetteOrigin::advertised(&session.client_info, &session.user_agent);
    let (headers, client) = developer_context(store, &settings, session).await?;
    let teams = client.list_teams(&headers).await?;
    let team = select_team(&teams, req.team_id.as_deref())?;
    let app = scope_app_to_team(job, &team.team_id).await?;

    report_stage(
        job.on_progress,
        "authenticating",
        45,
        "Checking the Apple Development certificate",
    );
    let apple = AppleTeam {
        client: &client,
        headers: &headers,
        team_id: &team.team_id,
    };
    let certificate = apple.certificate(req, secrets, apple_id).await?;

    ensure_not_cancelled(job.cancel)?;
    report_stage(
        job.on_progress,
        "provisioning",
        50,
        "Preparing App IDs and provisioning profiles",
    );
    let profiles = apple.provision(job, &app.report).await?;

    ensure_not_cancelled(job.cancel)?;
    report_stage(job.on_progress, "signing", 55, "Signing bundle inside-out");
    let remaining_app_ids = profiles.remaining_app_ids;
    let cert_expires_at = certificate.issued.expires_at;
    let profile_expires_at = sign_with_profiles(job, certificate.issued, profiles).await?;

    let apple_id = normalize_apple_id(apple_id);
    remember_account(store, &apple_id, team, origin, remaining_app_ids);
    let Some(udid) = install_target(req).filter(|udid| {
        !req.install_on_local_mac && local_mac::local_mac_udid().as_deref() != Some(*udid)
    }) else {
        return Ok(None);
    };
    let saved = SavedRecipe {
        recipe: req.recipe.clone(),
        custom_entitlements_path: req.custom_entitlements_path.clone(),
        extension_ids: Some(app.extensions),
        cached_inputs: true,
        imported_key: certificate.imported_key,
    };
    let recipe_json = serde_json::to_string(&saved).map_err(|error| {
        QlError::new(
            ErrorCode::Internal,
            format!("Save refresh recipe: {error}"),
            false,
        )
    })?;
    let signed_bundle_id = app.report.bundle_id;
    Ok(Some(ManagedAppRecord {
        id: req.refresh.as_ref().map_or_else(
            || format!("{udid}:{signed_bundle_id}"),
            |refresh| refresh.app.id.clone(),
        ),
        device_udid: udid.to_owned(),
        apple_id,
        team_id: team.team_id.clone(),
        original_bundle_id: app.previous.map_or_else(
            || job.report.bundle_id.clone(),
            |previous| previous.original_bundle_id,
        ),
        signed_bundle_id,
        app_name: app.report.display_name,
        ipa_storage_path: req.ipa_path.display().to_string(),
        recipe_json,
        signing_mode: "apple_id_sideload".to_owned(),
        cert_expires_at: Some(cert_expires_at),
        profile_expires_at: profile_expires_at.ok_or_else(|| {
            QlError::new(ErrorCode::IpaInvalidPlist, "Missing verified expiry", false)
        })?,
        auto_refresh: true,
        last_refreshed_at: Some(Utc::now()),
        last_error: None,
        status: "active".to_owned(),
    }))
}

/// The device that the profiles must include. An export has none.
fn install_target(req: &JobRequest) -> Option<&str> {
    req.target_udid
        .as_deref()
        .filter(|_| req.signing_mode != SigningMode::ExportIpa)
}

/// Gives the app the identifiers of its earlier installation, or new ones for this team.
async fn scope_app_to_team(job: &SigningJob<'_>, team_id: &str) -> Result<ScopedApp, QlError> {
    let SigningJob { req, store, .. } = *job;
    let previous = if req.signing_mode == SigningMode::AppleIdSideload && !req.install_on_local_mac
    {
        identity::resolve_update(
            store,
            req.target_udid.as_deref().unwrap_or_default(),
            &job.report.bundle_id,
            team_id,
            req.recipe.custom_bundle_id.as_deref(),
        )?
    } else {
        None
    };
    let dir = job.app_dir.to_owned();
    let team_id = team_id.to_owned();
    let custom = req.recipe.custom_bundle_id.is_some();
    let (report, previous) = blocking(move || {
        prepare_update(&dir, &team_id, custom, previous.as_ref()).map(|report| (report, previous))
    })
    .await?;
    let extensions = extension_ids(&report);
    let mut seen = std::collections::HashSet::new();
    if extensions.values().any(|id| {
        id.is_empty()
            || id.eq_ignore_ascii_case(&report.bundle_id)
            || !seen.insert(id.to_ascii_lowercase())
    }) {
        return Err(QlError::new(
            ErrorCode::AppleSigningIdentityChanged,
            "Invalid or duplicate extension Bundle ID. Review the selected extensions.",
            false,
        ));
    }
    if let Some(refresh) = &req.refresh {
        refresh.validate_bundle(&report.bundle_id, &extensions)?;
        refresh.check_current(store)?;
    }
    Ok(ScopedApp {
        report,
        extensions,
        previous,
    })
}

/// Requests to Apple on behalf of one team.
struct AppleTeam<'a> {
    client: &'a DeveloperClient,
    headers: &'a HeaderMap,
    team_id: &'a str,
}

impl AppleTeam<'_> {
    /// Finds the certificate for the job's key. Apple issues one only for a key made here.
    async fn certificate(
        &self,
        req: &JobRequest,
        secrets: LocalVaultSecretStore,
        apple_id: &str,
    ) -> Result<Certificate, QlError> {
        let key_request = req.clone();
        let account = apple_id.to_owned();
        let key_team = self.team_id.to_owned();
        let (secrets, (key, imported_key)) = blocking(move || {
            signing_key_for_job(&key_request, &secrets, &account, &key_team)
                .map(|pair| (secrets, pair))
        })
        .await?;
        let issued = self
            .client
            .issue_development_certificate(self.team_id, &key, imported_key.is_none(), self.headers)
            .await?;
        if req.reuse_development_p12
            && let Some(fingerprint) = &imported_key
        {
            let account =
                imported_key_account(&normalize_apple_id(apple_id), self.team_id, fingerprint);
            let key = issued.private_key_pem.clone();
            blocking(move || secrets.set_secret(KEYCHAIN_SERVICE, &account, &key)).await?;
        }
        Ok(Certificate {
            issued,
            imported_key,
        })
    }

    /// Registers the device and the identifiers, and downloads a profile for each of them.
    async fn provision(
        &self,
        job: &SigningJob<'_>,
        app: &PreflightReport,
    ) -> Result<Profiles, QlError> {
        if let Some(udid) = install_target(job.req) {
            self.client
                .ensure_device_registered(
                    self.team_id,
                    "Quantloadly iOS Device",
                    udid,
                    self.headers,
                )
                .await?;
        }
        // Only an explicit foreground request can change group membership.
        let groups = if job.req.refresh.is_none() {
            job.req.recipe.app_groups.as_slice()
        } else {
            &[]
        };
        let main = self
            .profile(&app.display_name, &app.bundle_id, groups)
            .await?;
        let mut profiles = Profiles {
            main: main.encoded_profile,
            plugins: BTreeMap::new(),
            grouped_plugins: Vec::new(),
            remaining_app_ids: main.remaining_app_ids,
        };
        for plugin in &app.plugins {
            ensure_not_cancelled(job.cancel)?;
            if plugin.bundle_id.is_empty() {
                continue;
            }
            // Requested groups also go to extensions whose original signature used
            // App Groups, so the app and its extensions share the same containers.
            let plugin_groups = extension_groups(groups, plugin);
            if !plugin_groups.is_empty() {
                profiles.grouped_plugins.push(plugin.relative_path.clone());
            }
            let profile = self
                .profile(&plugin.name, &plugin.bundle_id, plugin_groups)
                .await?;
            profiles.remaining_app_ids = profile.remaining_app_ids.or(profiles.remaining_app_ids);
            profiles
                .plugins
                .insert(plugin.relative_path.clone(), profile.encoded_profile);
        }
        Ok(profiles)
    }

    async fn profile(
        &self,
        name: &str,
        bundle_id: &str,
        groups: &[String],
    ) -> Result<ProvisioningProfileResult, QlError> {
        self.client
            .ensure_app_id_and_profile(self.team_id, name, bundle_id, self.headers, groups)
            .await
    }
}

/// Signs the app and returns the earliest expiry of its profiles.
async fn sign_with_profiles(
    job: &SigningJob<'_>,
    certificate: IssuedCertificate,
    profiles: Profiles,
) -> Result<Option<chrono::DateTime<Utc>>, QlError> {
    let app_dir = job.app_dir.to_path_buf();
    let entitlements = job.entitlements.clone();
    let target_udid = job.req.target_udid.clone();
    let requested_groups = job.req.recipe.app_groups.clone();
    blocking(move || {
        if !requested_groups.is_empty() {
            check_granted_groups(&profiles.main, &requested_groups)?;
            for path in &profiles.grouped_plugins {
                let profile = profiles.plugins.get(path).ok_or_else(|| {
                    QlError::new(ErrorCode::Internal, "Missing extension profile", false)
                })?;
                check_granted_groups(profile, &requested_groups)?;
            }
        }
        sign_app_bundle_inside_out(
            &app_dir,
            &SigningIdentity::CertificateAndKey {
                cert_der: &certificate.cert_der,
                private_key_pem: &certificate.private_key_pem,
                mobileprovision: &profiles.main,
                plugin_profiles: &profiles.plugins,
            },
            entitlements.as_deref(),
            target_udid.as_deref(),
        )
    })
    .await
}

fn check_granted_groups(profile: &[u8], requested: &[String]) -> Result<(), QlError> {
    let profile = ql_sign::provision::parse_verified_mobileprovision(profile)?;
    ql_apple::groups::check_grant(profile.entitlements_xml.as_deref(), requested)
}

fn remember_account(
    store: &StateStore,
    apple_id: &str,
    team: &DeveloperTeam,
    origin: ql_apple::AnisetteOrigin,
    remaining_app_ids: Option<i64>,
) {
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
                    .find(|account| account.apple_id == apple_id)
            })
            .map_or((None, Some(Utc::now())), |account| {
                (account.cached_app_ids_remaining, account.cached_at)
            }),
    };
    let _ = store.upsert_account(&AccountRecord {
        apple_id: apple_id.to_owned(),
        team_id: Some(team.team_id.clone()),
        team_name: Some(team.name.clone()),
        is_paid: team.is_paid,
        anisette_origin: origin.as_str().to_owned(),
        cached_app_ids_remaining,
        cached_at,
    });
}
