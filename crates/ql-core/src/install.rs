//! Standard and streaming installation pipelines.
use super::*;

// An internal cancellation stops the peer after a producer error. Only
// transport failures and this internal cancellation permit a fresh upload.
fn allow_repack(code: ErrorCode, producer_failed: bool, started: bool, cancelled: bool) -> bool {
    !started
        && !cancelled
        && (matches!(
            code,
            ErrorCode::DeviceTransportError | ErrorCode::DeviceWifiAsleep
        ) || (producer_failed && code == ErrorCode::JobCancelled))
}

#[test]
fn simultaneous_device_and_packing_failures_preserve_terminal_errors() {
    for code in [
        ErrorCode::DeviceUntrusted,
        ErrorCode::DeviceLocked,
        ErrorCode::DeviceInsufficientStorage,
    ] {
        assert!(!allow_repack(code, true, false, false));
    }
    assert!(allow_repack(ErrorCode::JobCancelled, true, false, false));
    assert!(!allow_repack(ErrorCode::JobCancelled, true, false, true));
    assert!(!allow_repack(
        ErrorCode::DeviceTransportError,
        true,
        true,
        false
    ));
}

/// Runs Apple ID auth & inside-out code signing concurrently with a single-file streaming `.ipa`
/// upload over AFC (`StreamingIpaWriter` -> `DeviceService::install_streaming_ipa`).
///
/// Returns `(pending_managed_app, installed_dynamically)`. When `installed_dynamically` is `false`,
/// the caller should fall back to standard `pack_ipa` + `install_signed_ipa`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_dynamic_apple_id_install(
    req: &JobRequest,
    udid: &str,
    app_dir: &Path,
    report: &ql_ipa::PreflightReport,
    custom_ent: Option<String>,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: &StageCallback,
    cancel: &CancellationToken,
    journal: &mut InstallJournal,
) -> Result<(Option<ManagedAppRecord>, bool), QlError> {
    let app_folder_name = app_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("App.app")
        .to_owned();
    let chunk_size = req.upload_chunk_mb.clamp(1, 16) * 1024 * 1024;
    let partition_dir = app_dir.to_path_buf();
    let (static_files, _) =
        tokio::task::spawn_blocking(move || partition_bundle_files(&partition_dir))
            .await
            .map_err(join_err)??;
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

    let mut sign_res: Option<Option<ManagedAppRecord>> = None;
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
        (Some(Err(err)), completed_static) => {
            stream_cancel.cancel();
            drop(tx);
            if completed_static.is_none() {
                let _ = static_task.await;
            }
            if allow_repack(
                err.code,
                matches!(completed_static, Some(Err(_))),
                installation_started.load(Ordering::Acquire),
                cancel.is_cancelled(),
            ) {
                return Ok((managed, false));
            }
            return Err(err);
        }
        (early, completed_static) => {
            stream_cancel.cancel();
            drop(tx);
            if early.is_none()
                && let Err(err) = upload_fut.await
                && !allow_repack(
                    err.code,
                    true,
                    installation_started.load(Ordering::Acquire),
                    cancel.is_cancelled(),
                )
            {
                return Err(err);
            }
            if completed_static.is_none() {
                let _ = static_task.await;
            }
            return Ok((managed, false));
        }
    };

    if let Some(refresh) = &req.refresh
        && let Err(error) = refresh.check_current(store)
    {
        stream_cancel.cancel();
        drop(tx);
        let _ = upload_fut.await;
        return Err(error);
    }

    if let Some(app) = &managed
        && let Err(error) = journal.arm(
            store,
            Installation {
                version: req
                    .recipe
                    .custom_version
                    .clone()
                    .unwrap_or_else(|| report.version.clone()),
                ..from_managed(app)
            },
        )
    {
        stream_cancel.cancel();
        drop(tx);
        let _ = upload_fut.await;
        return Err(error);
    }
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
            biased;
            res = &mut upload_fut => {
                if res.is_err() {
                    stream_cancel.cancel();
                }
                upload_result = Some(res);
            }
            res = &mut phase2_task, if !phase2_done => {
                phase2_done = true;
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => {
                        stream_cancel.cancel();
                        let dev_res = upload_fut.await;
                        if cancel.is_cancelled() {
                            return Err(QlError::new(
                                ErrorCode::JobCancelled,
                                "job cancelled",
                                false,
                            ));
                        }
                        if let Err(err) = dev_res
                            && !allow_repack(err.code,true,installation_started.load(Ordering::Acquire),cancel.is_cancelled())
                        {
                            return Err(err);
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
) -> Result<SideloadOutcome, QlError> {
    if cancel.is_cancelled() {
        return Err(QlError::new(
            ErrorCode::JobCancelled,
            "job cancelled",
            false,
        ));
    }

    req.validate()?;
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
    let result = execute_install(
        req,
        store,
        device_svc,
        if is_device {
            forwarding
        } else {
            on_progress.clone()
        },
        cancel,
        &mut journal,
    )
    .await;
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
    on_progress(StageProgress {
        stage: stage.to_owned(),
        percent: 100,
        message,
        terminal: true,
    });
    Ok(outcome)
}

async fn execute_install(
    mut req: JobRequest,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
    journal: &mut InstallJournal,
) -> Result<SideloadOutcome, QlError> {
    let signing = req.signing_plan()?;
    // Fast path: Normal Install preserves original IPA bytes untouched
    if signing == SigningPlan::Original {
        let udid = req.target_udid.as_deref().ok_or_else(|| {
            QlError::new(
                ErrorCode::DeviceTransportError,
                "target device UDID is required for Normal Install",
                false,
            )
        })?;
        let report = inspect_ipa(req.ipa_path.clone(), true).await?;
        verify_source(&req, &report)?;
        if let Some(old) = identity::direct_update(store, udid, &report.bundle_id)?
            && !old.signed_bundle_id.eq_ignore_ascii_case(&report.bundle_id)
        {
            return Err(QlError::new(
                ErrorCode::AppleSigningIdentityChanged,
                "This IPA has a different installed Bundle ID. Use the previous signing method to update in place.",
                false,
            ));
        }
        journal.arm(
            store,
            Installation {
                device_udid: udid.to_owned(),
                original_bundle_id: report.bundle_id.clone(),
                signed_bundle_id: report.bundle_id.clone(),
                team_id: None,
                extensions: extension_ids(&report),
                version: report.version,
                pending: false,
            },
        )?;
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
        return Ok(SideloadOutcome::Installed);
    }

    if let Some(refresh) = &req.refresh {
        on_progress(StageProgress {
            stage: "connecting".into(),
            percent: 5,
            message: "Checking device connection before refresh".into(),
            terminal: false,
        });
        device_svc
            .prepare_refresh(&refresh.app.device_udid, &cancel)
            .await?;
    }

    let mut staged = None;
    let mut refresh_error = None;
    let mut pinned = None;
    if req.auto_refresh
        && signing == SigningPlan::AppleId
        && req.signing_mode != SigningMode::ExportIpa
        && !req.install_on_local_mac
    {
        if req
            .refresh
            .as_ref()
            .is_some_and(|refresh| refresh.cached_inputs)
        {
            let ipa_path_pin = req.ipa_path.clone();
            pinned = Some(
                tokio::task::spawn_blocking(move || pin_cached_inputs(&ipa_path_pin))
                    .await
                    .map_err(join_err)??,
            );
            if let Some(refresh) = &req.refresh {
                refresh.check_current(store)?;
            }
        } else {
            let request = req.clone();
            match tokio::task::spawn_blocking(move || StagedInputs::stage(request))
                .await
                .map_err(join_err)?
            {
                Ok((request, inputs)) => {
                    req = request;
                    staged = Some(inputs);
                }
                Err(error) => {
                    if req.refresh.is_some() {
                        return Err(error);
                    }
                    req.auto_refresh = false;
                    refresh_error = Some(error);
                }
            }
        }
    }
    let _pinned = pinned;

    // Stage 1: Unpacking
    on_progress(StageProgress {
        stage: "unpacking".to_owned(),
        percent: 10,
        message: "Unpacking IPA safely".to_owned(),
        terminal: false,
    });
    let work_dir = std::env::temp_dir().join(format!("ql-job-{}", Uuid::new_v4()));
    let mut temp_guard = TempGuard(vec![work_dir.clone()]);
    let result = execute_workdir_install(
        req,
        store,
        device_svc,
        on_progress,
        cancel,
        journal,
        signing,
        staged,
        refresh_error,
        &work_dir,
        &mut temp_guard,
    )
    .await;
    temp_guard.cleanup().await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn execute_workdir_install(
    mut req: JobRequest,
    store: &StateStore,
    device_svc: &dyn DeviceService,
    on_progress: StageCallback,
    cancel: CancellationToken,
    journal: &mut InstallJournal,
    signing: SigningPlan,
    staged: Option<StagedInputs>,
    refresh_error: Option<QlError>,
    work_dir: &Path,
    temp_guard: &mut TempGuard,
) -> Result<SideloadOutcome, QlError> {
    let ipa_path_for_unpack = req.ipa_path.clone();
    let work_dir_for_unpack = work_dir.to_path_buf();
    let ignore_preflight = req.ignore_preflight_errors;
    let (app_dir, report) = tokio::task::spawn_blocking(move || {
        let app_dir = unpack_ipa_safe(&ipa_path_for_unpack, &work_dir_for_unpack)?;
        let report = analyze_app_bundle(&app_dir, ignore_preflight)?;
        Ok::<_, QlError>((app_dir, report))
    })
    .await
    .map_err(join_err)??;

    verify_source(&req, &report)?;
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
    let direct = if req.signing_mode == SigningMode::Pkcs12 && !req.install_on_local_mac {
        identity::direct_update(
            store,
            req.target_udid.as_deref().unwrap_or_default(),
            &report.bundle_id,
        )?
    } else {
        None
    };
    if let Some(previous) = &direct {
        if req
            .recipe
            .custom_bundle_id
            .as_ref()
            .is_some_and(|id| !id.eq_ignore_ascii_case(&previous.signed_bundle_id))
            || req
                .recipe
                .info_plist_overrides
                .contains_key("CFBundleIdentifier")
            || req
                .recipe
                .info_plist_removals
                .iter()
                .any(|key| key == "CFBundleIdentifier")
        {
            return Err(QlError::new(
                ErrorCode::AppleSigningIdentityChanged,
                "Clear the custom Bundle ID to reuse the installed ID.",
                false,
            ));
        }
        req.recipe.custom_bundle_id = Some(previous.signed_bundle_id.clone());
    }
    let recipe_clone = req.recipe.clone();
    tokio::task::spawn_blocking(move || {
        apply_patch_recipe(&app_dir_patch, &recipe_clone)?;
        if let Some(previous) = direct {
            ql_ipa::restore_extension_ids(&app_dir_patch, &previous.extensions)?;
        }
        Ok::<_, QlError>(())
    })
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
    let mut pending_managed_app: Option<ManagedAppRecord> = None;
    let mut installed_dynamically = false;
    let should_sign = signing != SigningPlan::Unsigned;
    if should_sign {
        let custom_ent = match req.custom_entitlements_path.clone() {
            Some(p) => Some(
                tokio::task::spawn_blocking(move || {
                    std::fs::read_to_string(&p).map_err(|e| {
                        QlError::new(
                            ErrorCode::IpaInvalidPlist,
                            format!("failed reading custom entitlements: {e}"),
                            false,
                        )
                    })
                })
                .await
                .map_err(join_err)??,
            ),
            None => None,
        };

        if signing == SigningPlan::Pkcs12
            && let Some(p12_path) = req.p12_path.clone()
        {
            on_progress(StageProgress {
                stage: "signing".to_owned(),
                percent: 55,
                message: "Signing bundle inside-out (.p12)".to_owned(),
                terminal: false,
            });
            let mp_path = req.mobileprovision_path.clone();
            let plugin_profiles = req.plugin_profiles.clone();
            let pass = req
                .p12_password
                .clone()
                .unwrap_or_else(|| SecretString::new(String::new()));
            let app_dir_sign = app_dir.clone();
            let target_udid = req.target_udid.clone();
            tokio::task::spawn_blocking(move || {
                let p12_bytes = std::fs::read(&p12_path).map_err(|e| {
                    QlError::new(
                        ErrorCode::Internal,
                        format!("failed reading .p12 certificate: {e}"),
                        false,
                    )
                })?;
                let mp_bytes = match &mp_path {
                    Some(mp) => Some(std::fs::read(mp).map_err(|e| {
                        QlError::new(
                            ErrorCode::IpaInvalidPlist,
                            format!("failed reading .mobileprovision: {e}"),
                            false,
                        )
                    })?),
                    None => None,
                };
                let id = SigningIdentity::Pkcs12 {
                    p12_bytes: &p12_bytes,
                    password: &pass,
                    mobileprovision: mp_bytes.as_deref(),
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
        } else if signing == SigningPlan::AdHoc {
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
                journal,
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

    if cancel.is_cancelled() && !installed_dynamically {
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
        let work_dir_pack = work_dir.to_path_buf();
        let out_ipa_pack = out_ipa.clone();
        tokio::task::spawn_blocking(move || pack_ipa(&work_dir_pack, &out_ipa_pack))
            .await
            .map_err(join_err)??;
        temp_guard.cleanup().await;
        let status_label = match signing {
            SigningPlan::Original | SigningPlan::Unsigned => "unsigned",
            SigningPlan::AdHoc => "ad-hoc-signed",
            SigningPlan::Pkcs12 => "certificate-signed",
            SigningPlan::AppleId => "Apple ID-signed",
        };
        on_progress(StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: format!("Exported {status_label} IPA to {}", out_ipa.display()),
            terminal: true,
        });
        return Ok(SideloadOutcome::Exported(out_ipa));
    }

    // Local Apple Silicon Mac Wrapper install
    if req.install_on_local_mac {
        on_progress(StageProgress {
            stage: "installing".to_owned(),
            percent: 85,
            message: "Wrapping iOS app for Apple Silicon Mac".to_owned(),
            terminal: false,
        });
        let app_dir_wrap = app_dir.clone();
        let installed = tokio::task::spawn_blocking(move || {
            local_mac::install_wrapped_ios_app(&app_dir_wrap, Path::new("/Applications"))
        })
        .await
        .map_err(join_err)??;
        temp_guard.cleanup().await;
        on_progress(StageProgress {
            stage: "completed".to_owned(),
            percent: 100,
            message: format!("Installed to {}", installed.display()),
            terminal: true,
        });
        return Ok(SideloadOutcome::Wrapped(installed));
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

        let work_dir_pack = work_dir.to_path_buf();
        let staged_ipa_pack = staged_ipa.clone();
        tokio::task::spawn_blocking(move || pack_ipa(&work_dir_pack, &staged_ipa_pack))
            .await
            .map_err(join_err)??;

        if let Some(refresh) = &req.refresh {
            refresh.check_current(store)?;
        }
        let app_dir_analyze = app_dir.clone();
        let actual =
            tokio::task::spawn_blocking(move || analyze_app_bundle(&app_dir_analyze, true))
                .await
                .map_err(join_err)??;
        let installation = match &pending_managed_app {
            Some(app) => Installation {
                version: actual.version,
                ..from_managed(app)
            },
            None => Installation {
                device_udid: udid.to_owned(),
                original_bundle_id: report.bundle_id.clone(),
                signed_bundle_id: actual.bundle_id.clone(),
                team_id: None,
                extensions: extension_ids(&actual),
                version: actual.version,
                pending: false,
            },
        };
        journal.arm(store, installation)?;
        device_svc
            .install_signed_ipa(udid, &staged_ipa, req.upload_chunk_mb, dev_cb, cancel)
            .await?;
    }

    let outcome = finish_install(
        store,
        pending_managed_app.filter(|_| req.auto_refresh),
        staged,
        req.refresh.as_ref(),
        refresh_error,
    );
    if matches!(outcome, SideloadOutcome::Installed)
        && req.auto_refresh
        && signing == SigningPlan::AppleId
    {
        let bundle_id = report.bundle_id.clone();
        let icon = report.icon_base64.clone();
        let _ = tokio::task::spawn_blocking(move || persist_app_icon(&bundle_id, icon.as_deref()))
            .await;
    }
    temp_guard.cleanup().await;
    Ok(outcome)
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
    if req.signing_mode == SigningMode::AppleIdSideload
        && (req
            .recipe
            .info_plist_overrides
            .contains_key("CFBundleIdentifier")
            || req
                .recipe
                .info_plist_removals
                .iter()
                .any(|k| k == "CFBundleIdentifier"))
    {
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
