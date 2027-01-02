//! Uploads the unchanged files of an app while it is being signed.
use super::*;
use std::pin::Pin;
use tokio::sync::mpsc::Sender;
use tokio::task::JoinHandle;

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

/// What the device reports about the upload. The user sees it only once signing is over.
#[derive(Default)]
struct UploadMonitor {
    signed: AtomicBool,
    percent: AtomicU8,
    installing: AtomicBool,
}

impl UploadMonitor {
    fn callback(self: &Arc<Self>, on_progress: &StageCallback) -> ql_device::ProgressCallback {
        let monitor = Arc::clone(self);
        let show = device_progress(on_progress);
        Arc::new(move |progress: InstallProgress| {
            if progress.stage == "installing" {
                monitor.installing.store(true, Ordering::Release);
            }
            if progress.stage == "uploading" {
                monitor.percent.store(progress.percent, Ordering::Relaxed);
            }
            if monitor.signed.load(Ordering::Acquire) {
                show(progress);
            }
        })
    }
}

/// One upload and the worker that feeds it.
struct Stream<'a> {
    upload: Pin<Box<dyn Future<Output = Result<(), QlError>> + Send + 'a>>,
    uploaded: Option<Result<(), QlError>>,
    /// Writes the files that signing leaves alone.
    packing: JoinHandle<Result<StreamingIpaWriter, QlError>>,
    packed: Option<Result<StreamingIpaWriter, QlError>>,
    chunks: Option<Sender<UploadChunk>>,
    monitor: Arc<UploadMonitor>,
    /// Cancelled by the user or by a failure on either side.
    stop: CancellationToken,
}

impl Stream<'_> {
    async fn close_upload(&mut self) {
        self.stop.cancel();
        self.chunks = None;
        if self.uploaded.is_none() {
            self.uploaded = Some((&mut self.upload).await);
        }
    }

    /// Ends both sides and waits for them, so that nothing touches the device or the files later.
    async fn close(&mut self) {
        self.close_upload().await;
        if self.packed.is_none() {
            self.packed = Some(joined((&mut self.packing).await));
        }
    }

    /// Returns normally if the signed app may be packed and sent again, or else the error.
    fn allow_new_upload(
        &self,
        error: QlError,
        packing_failed: bool,
        cancel: &CancellationToken,
    ) -> Result<(), QlError> {
        let started = self.monitor.installing.load(Ordering::Acquire);
        if allow_repack(error.code, packing_failed, started, cancel.is_cancelled()) {
            Ok(())
        } else {
            Err(error)
        }
    }

    /// Signs the app while its other files are being sent.
    async fn sign_meanwhile(
        &mut self,
        job: &SigningJob<'_>,
    ) -> Result<Option<ManagedAppRecord>, QlError> {
        let signing = authenticate_and_sign_apple_id(job);
        tokio::pin!(signing);
        let mut signed = None;
        while signed.is_none() || (self.packed.is_none() && self.uploaded.is_none()) {
            tokio::select! {
                result = &mut signing, if signed.is_none() => {
                    signed = Some(result?);
                    self.monitor.signed.store(true, Ordering::Release);
                    if self.uploaded.is_none() {
                        let percent = self.monitor.percent.load(Ordering::Relaxed);
                        report_stage(
                            job.on_progress,
                            "uploading",
                            overall_percent("uploading", percent),
                            format!("Streaming bundle to device ({percent}%)"),
                        );
                    }
                }
                result = &mut self.packing, if self.packed.is_none() && self.uploaded.is_none() => {
                    let result = joined(result);
                    if result.is_err() {
                        self.stop.cancel();
                    }
                    self.packed = Some(result);
                }
                result = &mut self.upload, if self.uploaded.is_none() => {
                    self.stop.cancel();
                    self.uploaded = Some(result);
                }
            }
        }
        Ok(signed.flatten())
    }

    /// Sends the signed files and waits for the installation. Returns `false` if the app must be
    /// packed and sent again.
    async fn finish(
        &mut self,
        mut writer: StreamingIpaWriter,
        app_dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<bool, QlError> {
        let app_dir = app_dir.to_path_buf();
        let chunks = self.chunks.take();
        let mut rest = tokio::task::spawn_blocking(move || {
            writer.write_remaining_bundle_files(&app_dir)?;
            writer.finish()?;
            chunks
                .and_then(|chunks| chunks.blocking_send(UploadChunk::Finish).ok())
                .ok_or_else(|| {
                    QlError::new(
                        ErrorCode::DeviceTransportError,
                        "device upload stream closed before finish",
                        true,
                    )
                })
        });
        let mut sent = false;
        let uploaded = loop {
            tokio::select! {
                biased;
                result = &mut self.upload => break result,
                result = &mut rest, if !sent => {
                    sent = true;
                    let crash = match result {
                        Ok(Ok(())) => continue,
                        Ok(Err(_)) => None,
                        Err(error) => Some(join_err(error)),
                    };
                    self.stop.cancel();
                    let uploaded = (&mut self.upload).await;
                    if let Some(error) = crash {
                        return Err(error);
                    }
                    ensure_not_cancelled(cancel)?;
                    if let Err(error) = uploaded {
                        self.allow_new_upload(error, true, cancel)?;
                    }
                    return Ok(false);
                }
            }
        };
        if uploaded.is_err() {
            self.stop.cancel();
        }
        if !sent {
            let _ = rest.await;
        }
        match uploaded {
            Ok(()) => Ok(true),
            Err(error) => self.allow_new_upload(error, false, cancel).map(|()| false),
        }
    }
}

/// Packs the files that signing leaves alone and passes them on in parts.
fn spawn_static_packing(
    job: &SigningJob<'_>,
    files: Vec<PathBuf>,
    chunks: Sender<UploadChunk>,
    stop: CancellationToken,
) -> JoinHandle<Result<StreamingIpaWriter, QlError>> {
    let folder = job
        .app_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("App.app")
        .to_owned();
    let chunk_size = job.req.upload_chunk_mb.clamp(1, 16) * 1024 * 1024;
    let source = job.req.ipa_path.clone();
    let app_dir = job.app_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let broken = |message| std::io::Error::new(std::io::ErrorKind::BrokenPipe, message);
        let mut writer = StreamingIpaWriter::new(folder, chunk_size, move |chunk| {
            if stop.is_cancelled() {
                return Err(broken("dynamic upload cancelled"));
            }
            chunks
                .blocking_send(UploadChunk::Data(chunk))
                .map_err(|_| broken("device upload channel closed"))
        })?;
        writer.write_static_files(&source, &app_dir, &files)?;
        Ok(writer)
    })
}

/// Last checks before the device may replace its app.
fn arm_journal(
    job: &SigningJob<'_>,
    managed: Option<&ManagedAppRecord>,
    journal: &mut InstallJournal,
) -> Result<(), QlError> {
    if let Some(refresh) = &job.req.refresh {
        refresh.check_current(job.store)?;
    }
    let Some(app) = managed else {
        return Ok(());
    };
    let version = job.req.recipe.custom_version.as_ref();
    journal.arm(
        job.store,
        Installation {
            version: version.unwrap_or(&job.report.version).clone(),
            ..from_managed(app)
        },
    )
}

/// Signs the app with an Apple ID while a single `.ipa` streams to the device
/// (`StreamingIpaWriter` -> `DeviceService::install_streaming_ipa`).
///
/// Returns `(pending_managed_app, installed)`. When `installed` is `false`, the caller packs the
/// signed app and installs it the usual way.
pub(super) async fn run_dynamic_apple_id_install(
    job: &SigningJob<'_>,
    udid: &str,
    device_svc: &dyn DeviceService,
    journal: &mut InstallJournal,
) -> Result<(Option<ManagedAppRecord>, bool), QlError> {
    let cancel = job.cancel;
    let app_dir = job.app_dir.to_path_buf();
    let (files, _) = blocking(move || partition_bundle_files(&app_dir)).await?;
    let source_bytes = std::fs::metadata(&job.req.ipa_path).map_or(1, |meta| meta.len().max(1));
    let remote_name = format!("ql-dyn-{}.ipa", Uuid::new_v4());
    let stop = cancel.child_token();
    let monitor = Arc::new(UploadMonitor::default());
    let (chunks, received) = tokio::sync::mpsc::channel::<UploadChunk>(4);
    let mut stream = Stream {
        packing: spawn_static_packing(job, files, chunks.clone(), stop.clone()),
        packed: None,
        upload: device_svc.install_streaming_ipa(
            udid,
            &remote_name,
            source_bytes,
            received,
            monitor.callback(job.on_progress),
            stop.clone(),
        ),
        uploaded: None,
        chunks: Some(chunks),
        monitor,
        stop,
    };

    let managed = match stream.sign_meanwhile(job).await {
        Ok(managed) => managed,
        Err(error) => {
            stream.close().await;
            return Err(error);
        }
    };
    if let Err(error) = ensure_not_cancelled(cancel) {
        stream.close().await;
        return Err(error);
    }
    let writer = match stream.packed.take() {
        Some(Ok(writer)) if stream.uploaded.is_none() => writer,
        packed => {
            // One side ended early: the device answered too soon or packing failed.
            let packing_failed = matches!(packed, Some(Err(_)));
            stream.packed = packed;
            stream.close().await;
            if let Some(Err(error)) = stream.uploaded.take() {
                stream.allow_new_upload(error, packing_failed, cancel)?;
            }
            return Ok((managed, false));
        }
    };
    if let Err(error) = arm_journal(job, managed.as_ref(), journal) {
        stream.close_upload().await;
        return Err(error);
    }
    let installed = stream.finish(writer, job.app_dir, cancel).await?;
    Ok((managed, installed))
}
