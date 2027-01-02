//! The installation, export and Local Mac pipeline.
use super::*;

/// What stays the same during one job.
struct Pipeline<'a> {
    store: &'a StateStore,
    device: &'a dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
    signing: SigningPlan,
}

/// An unpacked app and its report from before any change.
struct SourceApp {
    dir: PathBuf,
    report: PreflightReport,
}

/// Copies of the files that later refreshes of this app will use.
#[derive(Default)]
struct RefreshInputs {
    staged: Option<StagedInputs>,
    /// Why the copies could not be made. The app is installed without Auto-Refresh then.
    error: Option<QlError>,
    /// Keeps the copies that a refresh is reading.
    _pinned: Option<std::fs::File>,
}

/// Executes the 6-stage sideload / export / install pipeline with cancellation support.
pub async fn run_sideload_job(
    req: JobRequest,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
) -> Result<SideloadOutcome, QlError> {
    ensure_not_cancelled(&cancel)?;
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
        if store.install_pending(&refresh.app)? {
            return Err(QlError::new(
                ErrorCode::ManagedAppChanged,
                "Check the installation on the device before refreshing.",
                false,
            ));
        }
    }
    let mut journal = InstallJournal::default();
    let started = journal.started.clone();
    let callback = on_progress.clone();
    let forwarding: StageCallback = Arc::new(move |stage| {
        if stage.stage == "installing" {
            started.store(true, Ordering::Release);
        }
        if !stage.terminal {
            callback(stage);
        }
    });
    let is_device = req.signing_mode != SigningMode::ExportIpa && !req.install_on_local_mac;
    let manage = req.signing_mode == SigningMode::AppleIdSideload && req.auto_refresh;
    let refresh = req.refresh.is_some();
    let pipeline = Pipeline {
        store,
        device: device_svc,
        on_progress: if is_device {
            forwarding
        } else {
            on_progress.clone()
        },
        cancel,
        signing,
    };
    let result = pipeline.run(req, &mut journal).await;
    if !is_device {
        return result;
    }
    let outcome = journal.finish(store, result, manage, refresh)?;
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
    report_end(&on_progress, stage, message);
    Ok(outcome)
}

fn report_end(on_progress: &StageCallback, stage: &str, message: String) {
    on_progress(StageProgress {
        stage: stage.to_owned(),
        percent: 100,
        message,
        terminal: true,
    });
}

impl Pipeline<'_> {
    fn report(&self, stage: &str, percent: u8, message: impl Into<String>) {
        report_stage(&self.on_progress, stage, percent, message);
    }

    async fn run(
        &self,
        mut req: JobRequest,
        journal: &mut InstallJournal,
    ) -> Result<SideloadOutcome, QlError> {
        // Fast path: Normal Install preserves original IPA bytes untouched
        if self.signing == SigningPlan::Original {
            return self.install_original(&req, journal).await;
        }
        if let Some(refresh) = &req.refresh {
            self.report("connecting", 5, "Checking device connection before refresh");
            self.device
                .prepare_refresh(&refresh.app.device_udid, &self.cancel)
                .await?;
        }
        let inputs = self.keep_refresh_inputs(&mut req).await?;

        self.report("unpacking", 10, "Unpacking IPA safely");
        let work_dir = std::env::temp_dir().join(format!("ql-job-{}", Uuid::new_v4()));
        let mut temp = TempGuard(vec![work_dir.clone()]);
        let result = self
            .run_in(&work_dir, &mut temp, req, inputs, journal)
            .await;
        temp.cleanup().await;
        result
    }

    async fn install_original(
        &self,
        req: &JobRequest,
        journal: &mut InstallJournal,
    ) -> Result<SideloadOutcome, QlError> {
        let udid = target_device(req, "target device UDID is required for Normal Install")?;
        let report = inspect_ipa(req.ipa_path.clone(), true).await?;
        verify_source(req, &report)?;
        if let Some(old) = identity::direct_update(self.store, udid, &report.bundle_id)?
            && !old.signed_bundle_id.eq_ignore_ascii_case(&report.bundle_id)
        {
            return Err(QlError::new(
                ErrorCode::AppleSigningIdentityChanged,
                "This IPA has a different installed Bundle ID. Use the previous signing method to update in place.",
                false,
            ));
        }
        journal.arm(
            self.store,
            unmanaged_installation(udid, &report.bundle_id, &report),
        )?;
        // No other stage takes part, so the device's own percentage is the overall one.
        let on_progress = Arc::clone(&self.on_progress);
        let progress: ql_device::ProgressCallback = Arc::new(move |p: InstallProgress| {
            report_stage(&on_progress, p.stage, p.percent, p.message);
        });
        self.device
            .install_signed_ipa(
                udid,
                &req.ipa_path,
                req.upload_chunk_mb,
                progress,
                self.cancel.clone(),
            )
            .await?;
        Ok(SideloadOutcome::Installed)
    }

    /// Copies the inputs of a managed app, so that refreshes do not depend on the user's files.
    async fn keep_refresh_inputs(&self, req: &mut JobRequest) -> Result<RefreshInputs, QlError> {
        let mut inputs = RefreshInputs::default();
        if !req.auto_refresh
            || self.signing != SigningPlan::AppleId
            || req.signing_mode == SigningMode::ExportIpa
            || req.install_on_local_mac
        {
            return Ok(inputs);
        }
        if let Some(refresh) = &req.refresh
            && refresh.cached_inputs
        {
            let ipa_path = req.ipa_path.clone();
            inputs._pinned = Some(blocking(move || pin_cached_inputs(&ipa_path)).await?);
            refresh.check_current(self.store)?;
            return Ok(inputs);
        }
        let request = req.clone();
        let staged = tokio::task::spawn_blocking(move || StagedInputs::stage(request))
            .await
            .map_err(join_err)?;
        match staged {
            Ok((request, staged)) => {
                *req = request;
                inputs.staged = Some(staged);
            }
            Err(error) if req.refresh.is_some() => return Err(error),
            Err(error) => {
                req.auto_refresh = false;
                inputs.error = Some(error);
            }
        }
        Ok(inputs)
    }

    async fn run_in(
        &self,
        work_dir: &Path,
        temp: &mut TempGuard,
        mut req: JobRequest,
        inputs: RefreshInputs,
        journal: &mut InstallJournal,
    ) -> Result<SideloadOutcome, QlError> {
        let app = unpack_source(&req, work_dir).await?;
        ensure_not_cancelled(&self.cancel)?;

        self.report("patching", 25, "Applying IPA modifications and tweaks");
        self.patch(&mut req, &app).await?;
        ensure_not_cancelled(&self.cancel)?;

        let (managed, installed) = self.sign(&req, &app, journal).await?;
        if !installed {
            ensure_not_cancelled(&self.cancel)?;
        }
        if req.signing_mode == SigningMode::ExportIpa {
            return self.export(&req, work_dir, temp).await;
        }
        if req.install_on_local_mac {
            return self.install_on_this_mac(app.dir, temp).await;
        }
        if !installed {
            self.install_packed(&req, &app, work_dir, temp, managed.as_ref(), journal)
                .await?;
        }

        let outcome = finish_install(
            self.store,
            managed.filter(|_| req.auto_refresh),
            inputs.staged,
            req.refresh.as_ref(),
            inputs.error,
        );
        if matches!(outcome, SideloadOutcome::Installed)
            && req.auto_refresh
            && self.signing == SigningPlan::AppleId
        {
            let SourceApp { report, .. } = app;
            let _ = tokio::task::spawn_blocking(move || {
                persist_app_icon(&report.bundle_id, report.icon_base64.as_deref());
            })
            .await;
        }
        Ok(outcome)
    }

    async fn patch(&self, req: &mut JobRequest, app: &SourceApp) -> Result<(), QlError> {
        let previous = if req.signing_mode == SigningMode::Pkcs12 && !req.install_on_local_mac {
            identity::direct_update(
                self.store,
                req.target_udid.as_deref().unwrap_or_default(),
                &app.report.bundle_id,
            )?
        } else {
            None
        };
        if let Some(previous) = &previous {
            if req
                .recipe
                .custom_bundle_id
                .as_ref()
                .is_some_and(|id| !id.eq_ignore_ascii_case(&previous.signed_bundle_id))
                || changes_bundle_id_directly(&req.recipe)
            {
                return Err(QlError::new(
                    ErrorCode::AppleSigningIdentityChanged,
                    "Clear the custom Bundle ID to reuse the installed ID.",
                    false,
                ));
            }
            req.recipe.custom_bundle_id = Some(previous.signed_bundle_id.clone());
        }
        let dir = app.dir.clone();
        let recipe = req.recipe.clone();
        blocking(move || {
            apply_patch_recipe(&dir, &recipe)?;
            if let Some(previous) = previous {
                ql_ipa::restore_extension_ids(&dir, &previous.extensions)?;
            }
            Ok(())
        })
        .await
    }

    /// Signs the app unless it is exported unsigned. Returns the record for Auto-Refresh and
    /// whether the app is already on the device.
    async fn sign(
        &self,
        req: &JobRequest,
        app: &SourceApp,
        journal: &mut InstallJournal,
    ) -> Result<(Option<ManagedAppRecord>, bool), QlError> {
        if self.signing == SigningPlan::Unsigned {
            return Ok((None, false));
        }
        let entitlements = read_entitlements(req).await?;
        match self.signing {
            SigningPlan::Pkcs12 => {
                self.report("signing", 55, "Signing bundle inside-out (.p12)");
                sign_with_p12(req, app, entitlements).await?;
                return Ok((None, false));
            }
            SigningPlan::AdHoc => {
                self.report("signing", 55, "Signing bundle inside-out (Ad-hoc)");
                let dir = app.dir.clone();
                let target = req.target_udid.clone();
                blocking(move || {
                    sign_app_bundle_inside_out(
                        &dir,
                        &SigningIdentity::AdHoc,
                        entitlements.as_deref(),
                        target.as_deref(),
                    )
                })
                .await?;
                return Ok((None, false));
            }
            SigningPlan::AppleId | SigningPlan::Original | SigningPlan::Unsigned => {}
        }
        let job = SigningJob {
            req,
            app_dir: &app.dir,
            report: &app.report,
            entitlements,
            store: self.store,
            on_progress: &self.on_progress,
            cancel: &self.cancel,
        };
        // With Dynamic Upload, immutable files stream to the device while Apple answers
        // and the rest of the app is being signed.
        if req.dynamic_upload
            && req.signing_mode == SigningMode::AppleIdSideload
            && !req.install_on_local_mac
            && self.device.supports_streaming_ipa()
            && let Some(udid) = req.target_udid.as_deref()
        {
            return run_dynamic_apple_id_install(&job, udid, self.device, journal).await;
        }
        Ok((authenticate_and_sign_apple_id(&job).await?, false))
    }

    async fn export(
        &self,
        req: &JobRequest,
        work_dir: &Path,
        temp: &mut TempGuard,
    ) -> Result<SideloadOutcome, QlError> {
        let output = req.export_path.clone().ok_or_else(|| {
            QlError::new(
                ErrorCode::Internal,
                "export_path is required for Export IPA mode",
                false,
            )
        })?;
        self.report("exporting", 85, format!("Packing {}", output.display()));
        pack(work_dir, &output).await?;
        temp.cleanup().await;
        let label = match self.signing {
            SigningPlan::Original | SigningPlan::Unsigned => "unsigned",
            SigningPlan::AdHoc => "ad-hoc-signed",
            SigningPlan::Pkcs12 => "certificate-signed",
            SigningPlan::AppleId => "Apple ID-signed",
        };
        report_end(
            &self.on_progress,
            "completed",
            format!("Exported {label} IPA to {}", output.display()),
        );
        Ok(SideloadOutcome::Exported(output))
    }

    async fn install_on_this_mac(
        &self,
        app_dir: PathBuf,
        temp: &mut TempGuard,
    ) -> Result<SideloadOutcome, QlError> {
        self.report("installing", 85, "Wrapping iOS app for Apple Silicon Mac");
        let installed = blocking(move || {
            local_mac::install_wrapped_ios_app(&app_dir, Path::new("/Applications"))
        })
        .await?;
        temp.cleanup().await;
        report_end(
            &self.on_progress,
            "completed",
            format!("Installed to {}", installed.display()),
        );
        Ok(SideloadOutcome::Wrapped(installed))
    }

    /// Packs the signed app and installs it: the usual way, or after a broken stream.
    async fn install_packed(
        &self,
        req: &JobRequest,
        app: &SourceApp,
        work_dir: &Path,
        temp: &mut TempGuard,
        managed: Option<&ManagedAppRecord>,
        journal: &mut InstallJournal,
    ) -> Result<(), QlError> {
        let udid = target_device(req, "target device UDID is required")?;
        self.report("packing", 70, "Packing signed IPA");
        let ipa = std::env::temp_dir().join(format!("ql-signed-{}.ipa", Uuid::new_v4()));
        temp.0.push(ipa.clone());
        pack(work_dir, &ipa).await?;

        if let Some(refresh) = &req.refresh {
            refresh.check_current(self.store)?;
        }
        let dir = app.dir.clone();
        let signed = blocking(move || analyze_app_bundle(&dir, true)).await?;
        let installation = match managed {
            Some(app) => Installation {
                version: signed.version,
                ..from_managed(app)
            },
            None => unmanaged_installation(udid, &app.report.bundle_id, &signed),
        };
        journal.arm(self.store, installation)?;
        self.device
            .install_signed_ipa(
                udid,
                &ipa,
                req.upload_chunk_mb,
                device_progress(&self.on_progress),
                self.cancel.clone(),
            )
            .await
    }
}

fn target_device<'a>(req: &'a JobRequest, missing: &str) -> Result<&'a str, QlError> {
    req.target_udid
        .as_deref()
        .ok_or_else(|| QlError::new(ErrorCode::DeviceTransportError, missing, false))
}

/// An installation that no Apple ID of this Mac owns.
fn unmanaged_installation(udid: &str, source_id: &str, app: &PreflightReport) -> Installation {
    Installation {
        device_udid: udid.to_owned(),
        original_bundle_id: source_id.to_owned(),
        signed_bundle_id: app.bundle_id.clone(),
        team_id: None,
        extensions: extension_ids(app),
        version: app.version.clone(),
        pending: false,
    }
}

async fn pack(work_dir: &Path, ipa: &Path) -> Result<(), QlError> {
    let (work_dir, ipa) = (work_dir.to_path_buf(), ipa.to_path_buf());
    blocking(move || pack_ipa(&work_dir, &ipa)).await
}

async fn unpack_source(req: &JobRequest, work_dir: &Path) -> Result<SourceApp, QlError> {
    let ipa_path = req.ipa_path.clone();
    let work_dir = work_dir.to_path_buf();
    let ignore_preflight = req.ignore_preflight_errors;
    let app = blocking(move || {
        let dir = unpack_ipa_safe(&ipa_path, &work_dir)?;
        let report = analyze_app_bundle(&dir, ignore_preflight)?;
        Ok(SourceApp { dir, report })
    })
    .await?;
    verify_source(req, &app.report)?;
    if !app.report.errors.is_empty() {
        let code = if app.report.is_encrypted {
            ErrorCode::IpaEncryptedBinary
        } else {
            ErrorCode::IpaUnsupportedBundle
        };
        return Err(QlError::new(code, app.report.errors.join("; "), false));
    }
    Ok(app)
}

async fn read_entitlements(req: &JobRequest) -> Result<Option<String>, QlError> {
    let Some(path) = req.custom_entitlements_path.clone() else {
        return Ok(None);
    };
    blocking(move || {
        std::fs::read_to_string(&path).map(Some).map_err(|e| {
            QlError::new(
                ErrorCode::IpaInvalidPlist,
                format!("failed reading custom entitlements: {e}"),
                false,
            )
        })
    })
    .await
}

async fn sign_with_p12(
    req: &JobRequest,
    app: &SourceApp,
    entitlements: Option<String>,
) -> Result<(), QlError> {
    let req = req.clone();
    let dir = app.dir.clone();
    blocking(move || {
        let p12_path = req.p12_path.as_deref().ok_or_else(|| {
            QlError::new(ErrorCode::ConfigInvalid, "a .p12 file is required", false)
        })?;
        let p12_bytes = std::fs::read(p12_path).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("failed reading .p12 certificate: {e}"),
                false,
            )
        })?;
        let profile = match &req.mobileprovision_path {
            Some(path) => Some(std::fs::read(path).map_err(|e| {
                QlError::new(
                    ErrorCode::IpaInvalidPlist,
                    format!("failed reading .mobileprovision: {e}"),
                    false,
                )
            })?),
            None => None,
        };
        let password = req
            .p12_password
            .unwrap_or_else(|| SecretString::new(String::new()));
        sign_app_bundle_inside_out(
            &dir,
            &SigningIdentity::Pkcs12 {
                p12_bytes: &p12_bytes,
                password: &password,
                mobileprovision: profile.as_deref(),
                plugin_profiles: &req.plugin_profiles,
            },
            entitlements.as_deref(),
            req.target_udid.as_deref(),
        )?;
        Ok(())
    })
    .await
}

/// Whether the recipe edits the Bundle ID in Info.plist instead of through its own field.
fn changes_bundle_id_directly(recipe: &PatchRecipe) -> bool {
    const KEY: &str = "CFBundleIdentifier";
    recipe.info_plist_overrides.contains_key(KEY)
        || recipe.info_plist_removals.iter().any(|key| key == KEY)
}

fn verify_source(req: &JobRequest, report: &PreflightReport) -> Result<(), QlError> {
    if req
        .expected_source_id
        .as_ref()
        .is_some_and(|id| !id.eq_ignore_ascii_case(&report.bundle_id))
    {
        return Err(QlError::new(
            ErrorCode::AppleSigningIdentityChanged,
            "The selected IPA has a different Bundle ID. Inspect the package again.",
            false,
        ));
    }
    if let Some(refresh) = &req.refresh
        && !refresh
            .app
            .original_bundle_id
            .eq_ignore_ascii_case(&report.bundle_id)
        && !refresh
            .app
            .signed_bundle_id
            .eq_ignore_ascii_case(&report.bundle_id)
    {
        return Err(QlError::new(
            ErrorCode::AppleSigningIdentityChanged,
            "Saved IPA does not match the installed app. Select the correct source.",
            false,
        ));
    }
    if req.signing_mode == SigningMode::AppleIdSideload && changes_bundle_id_directly(&req.recipe) {
        return Err(QlError::new(
            ErrorCode::ConfigInvalid,
            "Use the Bundle ID field instead of overriding CFBundleIdentifier.",
            false,
        ));
    }
    Ok(())
}

pub(super) fn finish_install(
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
    let published = match refresh {
        Some(refresh) => store.publish_installed_refresh(&record, &refresh.app),
        None => store.publish_managed_app(&record),
    };
    match published {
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
