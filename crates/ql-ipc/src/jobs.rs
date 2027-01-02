//! Progress delivery and reconnectable job results.

use super::dispatch::{Answer, INVALID_PARAMS, JOB, OrRefuse, Refusal, required_text, text};
use super::*;
use ql_core::{StageCallback, StageProgress};

pub(super) async fn start(
    params: Value,
    state: &Arc<ServerState>,
    tx: mpsc::Sender<String>,
) -> Answer {
    let job_id = request_id(&params).or_refuse(INVALID_PARAMS)?;
    let started = json!({ "job_id": job_id });
    let store = Arc::clone(&state.store);
    let known_id = job_id.clone();
    if matches!(
        run_blocking(move || store.job_status::<JobStatus>(&known_id)).await,
        Ok(Some(_))
    ) {
        return Ok(started);
    }
    let request: ql_core::JobRequest = serde_json::from_value(params)
        .map_err(|e| Refusal::invalid(format!("invalid job.start params: {e}")))?;
    request.validate().or_refuse(INVALID_PARAMS)?;
    let Some((guard, cancel)) = state.register_tracked_job(&job_id).await.or_refuse(JOB)? else {
        return Ok(started);
    };

    let state = Arc::clone(state);
    tokio::spawn(async move {
        let _guard = guard;
        let device = ql_device::IdeviceService::new();
        let (progress, callback) = JobProgress::new(
            &job_id,
            &tx,
            Some(state.store.clone()),
            !request.install_on_local_mac,
        );
        let result =
            ql_core::run_sideload_job(request, &state.store, &device, callback, cancel).await;
        progress.finish(result.map(|_| ())).await;
    });
    Ok(started)
}

pub(super) async fn status(params: &Value, state: &Arc<ServerState>) -> Answer {
    let job_id = text(params, "job_id")
        .ok_or_else(|| Refusal::invalid("missing job_id"))?
        .to_owned();
    let state = Arc::clone(state);
    run_blocking(move || {
        let status = state.store.job_status::<JobStatus>(&job_id)?;
        Ok(status.map(|status| {
            let active = state.lock_jobs().contains_key(&job_id);
            status.response(&job_id, active)
        }))
    })
    .await
    .or_refuse(JOB)?
    .ok_or_else(|| Refusal::new(JOB, "The job has no saved status", ErrorCode::JobNotFound))
}

pub(super) fn cancel(params: &Value, state: &ServerState) -> Answer {
    let job_id = required_text(params, "job_id")?;
    match state.lock_jobs().get(job_id) {
        Some(job) => job.cancel(),
        None => {
            return Err(Refusal::new(
                -32004,
                "job not found",
                ErrorCode::JobNotFound,
            ));
        }
    }
    Ok(json!({ "cancelled": true, "job_id": job_id }))
}

/// A job that only counts, for tests of progress and cancellation.
#[cfg(any(test, all(debug_assertions, feature = "test-rpc")))]
pub(super) fn start_demo(
    params: &Value,
    state: &Arc<ServerState>,
    tx: mpsc::Sender<String>,
) -> Answer {
    let number = |key, default| params.get(key).and_then(Value::as_u64).unwrap_or(default);
    let steps = number("steps", 5).min(100);
    let step_delay = Duration::from_millis(number("step_delay_ms", 20).min(2_000));
    let job_id = Uuid::new_v4().to_string();
    let cancel = state.register_job(&job_id).or_refuse(JOB)?;
    let started = json!({ "job_id": job_id });
    let guard = JobSlotGuard::new(Arc::clone(state), job_id.clone());
    tokio::spawn(async move {
        let _guard = guard;
        let notification = |stage: &str, percent: u64, message: String, terminal: bool| {
            json!({
                "jsonrpc": "2.0",
                "method": "job.progress",
                "params": {
                    "job_id": job_id,
                    "stage": stage,
                    "percent": percent,
                    "message": message,
                    "terminal": terminal,
                },
            })
            .to_string()
        };
        for step in 1..=steps {
            tokio::select! {
                () = tx.closed() => break,
                () = cancel.cancelled() => {
                    let message = "job cancelled by client".to_owned();
                    let _ = tx.send(notification("cancelled", 0, message, true)).await;
                    break;
                }
                () = tokio::time::sleep(step_delay) => {
                    let terminal = step == steps;
                    let stage = if terminal { "completed" } else { "running" };
                    let message = format!("step {step}/{steps}");
                    let percent = step * 100 / steps;
                    if tx.send(notification(stage, percent, message, terminal)).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    Ok(started)
}

pub(super) fn request_id(params: &Value) -> Result<String, QlError> {
    match params.get("client_job_id") {
        None => Ok(Uuid::new_v4().to_string()),
        Some(value) => value
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .map(|id| id.to_string())
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::IpcProtocolError,
                    "client_job_id must be a UUID",
                    false,
                )
            }),
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct JobStatus {
    progress: StageProgress,
    installation_started: bool,
    pid: u32,
    #[serde(default)]
    pid_started_at: Option<(u64, u64)>,
    #[serde(default)]
    error_code: Option<ErrorCode>,
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn process_start_time(pid: u32) -> Option<(u64, u64)> {
    let pid = i32::try_from(pid).ok().filter(|p| *p > 0)?;
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    // SAFETY: proc_pidinfo writes at most `size` bytes into `info` when it returns `size`.
    let ret = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast::<libc::c_void>(),
            size,
        )
    };
    if ret == size {
        // SAFETY: `ret == size` guarantees the kernel fully initialized `info`.
        let info = unsafe { info.assume_init() };
        Some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    } else {
        None
    }
}

#[cfg(not(target_os = "macos"))]
fn process_start_time(_pid: u32) -> Option<(u64, u64)> {
    None
}

impl JobStatus {
    pub(super) fn queued() -> Self {
        let pid = std::process::id();
        Self {
            progress: StageProgress {
                stage: "queued".to_owned(),
                percent: 0,
                message: "Job accepted".to_owned(),
                terminal: false,
            },
            installation_started: false,
            pid,
            pid_started_at: process_start_time(pid),
            error_code: None,
        }
    }

    fn wire_progress(&self, id: &str) -> Value {
        json!({
            "job_id": id,
            "stage": self.progress.stage,
            "percent": self.progress.percent,
            "message": self.progress.message,
            "terminal": self.progress.terminal,
            "installation_started": self.installation_started,
            "error_code": self.error_code,
        })
    }

    #[allow(unsafe_code)]
    pub(super) fn response(mut self, id: &str, active_here: bool) -> Value {
        let alive_elsewhere = self.pid != std::process::id()
            && i32::try_from(self.pid)
                .ok()
                .filter(|pid| *pid > 0)
                .is_some_and(|pid| {
                    // Signal zero checks existence and does not stop or signal the process.
                    let alive = unsafe { libc::kill(pid, 0) == 0 };
                    if !alive {
                        return false;
                    }
                    match self.pid_started_at {
                        Some(expected) => process_start_time(self.pid) == Some(expected),
                        None => true,
                    }
                });
        if !self.progress.terminal && !active_here && !alive_elsewhere {
            self.progress.terminal = true;
            if self.installation_started {
                self.progress.stage = "outcome_unknown".to_owned();
                self.progress.message =
                    "The job reached the installation stage. Check the app on the device before retrying.".to_owned();
            } else {
                self.progress.stage = "interrupted".to_owned();
                self.progress.message =
                    "The daemon stopped before reporting an installation request.".to_owned();
            }
        }
        self.wire_progress(id)
    }
}

pub(super) struct JobProgress {
    id: String,
    tx: mpsc::Sender<String>,
    store: Option<Arc<ql_store::StateStore>>,
    /// An iPhone or iPad can finish an installation after the connection to it is lost.
    on_device: bool,
    status: std::sync::Mutex<JobStatus>,
    terminal: std::sync::Mutex<Option<StageProgress>>,
}

impl JobProgress {
    pub(super) fn new(
        id: &str,
        tx: &mpsc::Sender<String>,
        store: Option<Arc<ql_store::StateStore>>,
        on_device: bool,
    ) -> (Arc<Self>, StageCallback) {
        let progress = Arc::new(Self {
            id: id.to_owned(),
            tx: tx.clone(),
            store,
            on_device,
            status: std::sync::Mutex::new(JobStatus::queued()),
            terminal: std::sync::Mutex::new(None),
        });
        let callback_progress = progress.clone();
        let callback = Arc::new(move |stage: StageProgress| {
            if stage.terminal {
                *callback_progress
                    .terminal
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stage);
                return;
            }
            if let Some(encoded) = callback_progress.record(stage, None) {
                let _ = callback_progress.tx.try_send(encoded);
            }
        });
        (progress, callback)
    }

    fn record(&self, progress: StageProgress, error_code: Option<ErrorCode>) -> Option<String> {
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let persist = progress.terminal || status.progress.stage != progress.stage;
        // Both stages come before any installation request for the current app.
        if matches!(progress.stage.as_str(), "connecting" | "unpacking") {
            status.installation_started = false;
        }
        status.installation_started |= progress.stage == "installing";
        status.progress = progress;
        status.error_code = error_code;
        if persist
            && let Some(store) = &self.store
            && let Err(error) = store.save_job_status(&self.id, &*status)
        {
            warn!(code = ?error.code, "Could not save job status");
        }
        serde_json::to_string(&RpcNotification {
            jsonrpc: "2.0",
            method: "job.progress".to_owned(),
            params: status.wire_progress(&self.id),
        })
        .ok()
    }

    pub(super) async fn finish(&self, result: Result<(), QlError>) {
        let started = self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .installation_started;
        let error_code = result.as_ref().err().map(|error| error.code);
        let progress = match result {
            Ok(()) => self
                .terminal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .unwrap_or_else(|| StageProgress {
                    stage: "completed".to_owned(),
                    percent: 100,
                    message: "Job complete".to_owned(),
                    terminal: true,
                }),
            Err(error) => {
                let uncertain = started && self.on_device && !ql_device::is_install_verdict(&error);
                let stage = if uncertain {
                    "outcome_unknown"
                } else if error.code == ErrorCode::JobCancelled {
                    "cancelled"
                } else {
                    "failed"
                };
                let message = if uncertain {
                    format!(
                        "{}. The request reached the installation stage. Check the app on the device before retrying.",
                        error.message
                    )
                } else {
                    error.message
                };
                StageProgress {
                    stage: stage.to_owned(),
                    percent: 0,
                    message,
                    terminal: true,
                }
            }
        };
        if let Some(encoded) = self.record(progress, error_code) {
            let _ = tokio::time::timeout(WRITE_TIMEOUT, self.tx.send(encoded)).await;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn durable_job_status_survives_a_lost_connection() {
        let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
        assert!(
            store
                .reserve_job_status("fixture", &JobStatus::queued())
                .unwrap()
        );
        assert!(
            !store
                .reserve_job_status("fixture", &JobStatus::queued())
                .unwrap()
        );
        let (sender, receiver) = mpsc::channel(1);
        let (progress, callback) = JobProgress::new("fixture", &sender, Some(store.clone()), true);
        drop(receiver);
        let queued = store.job_status::<JobStatus>("fixture").unwrap().unwrap();
        assert_eq!(queued.response("fixture", false)["stage"], "interrupted");
        callback(StageProgress {
            stage: "installing".into(),
            percent: 90,
            message: "Installing fixture".into(),
            terminal: false,
        });
        let installing = store.job_status::<JobStatus>("fixture").unwrap().unwrap();
        assert_eq!(
            installing.response("fixture", false)["stage"],
            "outcome_unknown"
        );
        progress.finish(Ok(())).await;
        let completed = store.job_status::<JobStatus>("fixture").unwrap().unwrap();
        let response = completed.response("fixture", false);
        assert_eq!(response["stage"], "completed");
        assert_eq!(response["terminal"], true);
        assert_eq!(response["installation_started"], true);
    }

    #[tokio::test]
    async fn cancelling_before_the_next_app_does_not_doubt_the_finished_one() {
        for (stages, expected) in [
            (
                &["connecting", "unpacking", "installing", "connecting"][..],
                "cancelled",
            ),
            (
                &["connecting", "unpacking", "installing"][..],
                "outcome_unknown",
            ),
        ] {
            let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
            let (sender, receiver) = mpsc::channel(1);
            let (progress, callback) =
                JobProgress::new("refresh", &sender, Some(store.clone()), true);
            drop(receiver);
            for stage in stages {
                callback(StageProgress {
                    stage: (*stage).to_owned(),
                    percent: 50,
                    message: "fixture".into(),
                    terminal: false,
                });
            }
            let cancelled = QlError::new(ErrorCode::JobCancelled, "cancelled", false);
            progress.finish(Err(cancelled)).await;
            let status = store.job_status::<JobStatus>("refresh").unwrap().unwrap();
            assert_eq!(status.response("refresh", false)["stage"], expected);
        }
    }

    #[tokio::test]
    async fn only_a_verdict_from_the_device_settles_a_started_installation() {
        let error = |code| QlError::new(code, "fixture", false);
        let verdict = |code| error(code).with_raw_code(ql_device::INSTALLD_VERDICT);
        for (stage, on_device, error, expected) in [
            (
                "installing",
                true,
                error(ErrorCode::DeviceLocked),
                "outcome_unknown",
            ),
            (
                "installing",
                true,
                error(ErrorCode::Internal),
                "outcome_unknown",
            ),
            (
                "installing",
                true,
                verdict(ErrorCode::DeviceTransportError),
                "failed",
            ),
            (
                "installing",
                true,
                verdict(ErrorCode::DeviceInsufficientStorage),
                "failed",
            ),
            ("uploading", true, error(ErrorCode::DeviceLocked), "failed"),
            // This Mac reports the result of its own installation itself.
            (
                "installing",
                false,
                error(ErrorCode::DeviceInstallFailed),
                "failed",
            ),
        ] {
            let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
            let (sender, _receiver) = mpsc::channel(4);
            let (progress, callback) =
                JobProgress::new("install", &sender, Some(store.clone()), on_device);
            callback(StageProgress {
                stage: stage.to_owned(),
                percent: 90,
                message: "fixture".into(),
                terminal: false,
            });
            let code = error.code;
            progress.finish(Err(error)).await;
            let status = store.job_status::<JobStatus>("install").unwrap().unwrap();
            assert_eq!(
                status.response("install", false)["stage"],
                expected,
                "{stage} {code:?}"
            );
        }
    }

    #[tokio::test]
    async fn certificate_failure_is_persisted_before_installation() {
        let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
        let (sender, receiver) = mpsc::channel(1);
        let (progress, _) = JobProgress::new("certificate", &sender, Some(store.clone()), true);
        drop(receiver);
        progress
            .finish(Err(QlError::new(
                ErrorCode::AppleDevelopmentCertificateUnavailable,
                "Fixture certificate unavailable",
                false,
            )))
            .await;
        let status = store
            .job_status::<JobStatus>("certificate")
            .unwrap()
            .unwrap();
        let response = status.response("certificate", false);
        assert_eq!(response["stage"], "failed");
        assert_eq!(
            response["error_code"],
            "APPLE_DEVELOPMENT_CERTIFICATE_UNAVAILABLE"
        );
        assert_eq!(response["installation_started"], false);
    }

    #[test]
    fn pid_reuse_with_different_start_time_marks_job_interrupted() {
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let child = ChildGuard(
            std::process::Command::new("/bin/sleep")
                .arg("10")
                .spawn()
                .unwrap(),
        );
        let pid = child.0.id();
        let actual_start = process_start_time(pid);

        let reused = JobStatus {
            progress: StageProgress {
                stage: "running".into(),
                percent: 40,
                message: "In progress".into(),
                terminal: false,
            },
            installation_started: false,
            pid,
            pid_started_at: Some((1, 1)),
            error_code: None,
        };
        let reused_resp = reused.response("reused-job", false);
        assert_eq!(reused_resp["terminal"], true);
        assert_eq!(reused_resp["stage"], "interrupted");

        let still_alive = JobStatus {
            progress: StageProgress {
                stage: "running".into(),
                percent: 40,
                message: "In progress".into(),
                terminal: false,
            },
            installation_started: false,
            pid,
            pid_started_at: actual_start,
            error_code: None,
        };
        let alive_resp = still_alive.response("alive-job", false);
        assert_eq!(alive_resp["terminal"], false);
        assert_eq!(alive_resp["stage"], "running");
    }
}
