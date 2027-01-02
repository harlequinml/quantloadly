//! `quantloadlyd` — unified Rust binary acting as CLI, launchd background daemon, and GUI IPC backend.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};
use ql_ipc::{ServerConfig, TransportMode, run_server_with_shutdown};
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "quantloadlyd", version, about = "Quantloadly daemon and CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the JSON-RPC 2.0 IPC server (Unix socket, launchd socket activation, or --stdio).
    Serve {
        /// Communicate over stdin/stdout (fallback when LaunchAgent is not registered).
        #[arg(long, conflicts_with_all = ["socket", "launchd_socket"])]
        stdio: bool,

        /// Bind directly to a Unix domain socket path (chmod 0600, <= 104 bytes).
        #[arg(long, conflicts_with = "launchd_socket")]
        socket: Option<PathBuf>,

        /// Adopt a launchd-activated socket by plist Sockets key name.
        #[arg(long)]
        launchd_socket: Option<String>,

        /// Idle timeout in seconds before exiting when no clients or jobs are active.
        #[arg(long, default_value_t = 60)]
        idle_timeout_secs: u64,
    },

    /// One-shot background refresh wakeup.
    Refresh {
        /// Run at background priority (`PRIO_DARWIN_BG`): Efficiency cores and throttled I/O.
        /// On by default, except with `--force`.
        #[arg(long, action = clap::ArgAction::Set)]
        background_qos: Option<bool>,

        /// Refresh all auto-refresh apps on connected iOS devices even if not yet due.
        #[arg(long, default_value_t = false)]
        force: bool,

        /// Print the result of every app as one JSON line for the bundled menu helper.
        #[arg(long, hide = true)]
        json: bool,
    },

    /// CLI subcommands.
    Cli {
        #[command(subcommand)]
        sub: CliCommand,
    },
}

#[derive(Debug, Subcommand)]
enum CliCommand {
    /// List connected USB and Wi-Fi iOS/iPadOS devices.
    Devices {
        /// Output JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
    /// Install an already-signed `.ipa` onto a connected device.
    InstallSigned {
        /// Path to the signed `.ipa` file.
        ipa: PathBuf,
        /// Target device UDID (defaults to first connected device if omitted).
        #[arg(long)]
        udid: Option<String>,
        /// AFC upload chunk size in MiB (1..=16).
        #[arg(long, default_value_t = 1)]
        chunk_mb: usize,
    },
    /// Inspect an `.ipa` file (preflight architectures, FairPlay encryption, PlugIns, App IDs).
    Inspect {
        ipa: PathBuf,
        #[arg(long)]
        ignore_preflight: bool,
    },
    /// Import a signed Apple protocol profile for subsequent daemon launches.
    ProfileImport { path: PathBuf },
    /// Print active Apple protocol-profile status.
    ProfileStatus,
    /// Forget the imported protocol profile and return to the built-in one.
    ProfileReset {
        /// Confirm that the imported profile and its version history are removed.
        #[arg(long)]
        confirm: bool,
    },
    /// Move a vault that this Mac cannot decrypt aside so sign-in can start over.
    /// The previous files are renamed, never deleted.
    VaultRecover {
        /// Confirm that saved Apple sessions and development keys must be entered again.
        #[arg(long)]
        confirm: bool,
    },
    /// Print current Auto-Refresh settings, connected iOS devices, and managed apps.
    Status {
        /// Output JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
        /// Omit saved recipes for the bundled menu helper.
        #[arg(long, requires = "json", hide = true)]
        menu: bool,
    },
}

#[derive(serde::Serialize)]
struct DaemonStatusOutput {
    auto_refresh_enabled: bool,
    refresh_window_hours: i64,
    due_connected_count: usize,
    show_menu_bar_icon: bool,
    privacy_mode: bool,
    notifications_enabled: bool,
    refresh_results_enabled: bool,
    devices: Vec<ql_device::DeviceSummary>,
    managed_apps: Vec<RefreshAppStatus>,
    device_discovery_failed: bool,
}

/// What the helper reads after a refresh: the summary, or why there is none.
fn refresh_report(
    result: &Result<ql_core::RefreshSummary, ql_types::QlError>,
) -> serde_json::Result<String> {
    match result {
        Ok(summary) => serde_json::to_string(summary),
        Err(error) => serde_json::to_string(&serde_json::json!({ "error_code": error.code })),
    }
}

#[derive(serde::Serialize)]
struct RefreshAppStatus {
    #[serde(flatten)]
    app: ql_store::ManagedAppRecord,
    input_unavailable: bool,
    effective_expiry: chrono::DateTime<chrono::Utc>,
}

fn sweep_orphaned_daemon_temp_files() {
    sweep_orphaned_temp_files_in(&std::env::temp_dir());
}

fn sweep_orphaned_temp_files_in(directory: &std::path::Path) {
    let cutoff = std::time::SystemTime::now()
        .checked_sub(Duration::from_secs(24 * 3600))
        .unwrap_or(std::time::UNIX_EPOCH);
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let is_job_dir = name_str.starts_with("ql-job-") || name_str.starts_with("ql-inspect-");
        let is_signed_ipa = name_str.starts_with("ql-signed-") && name_str.ends_with(".ipa");
        if !is_job_dir && !is_signed_ipa {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let is_stale = meta.modified().is_ok_and(|mtime| mtime <= cutoff);
        if !is_stale {
            continue;
        }
        if is_job_dir && meta.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else if is_signed_ipa && meta.is_file() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn spawn_shutdown_signal_watcher(
    cancel: tokio_util::sync::CancellationToken,
) -> Result<tokio::task::JoinHandle<()>> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    Ok(tokio::spawn(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        cancel.cancel();
    }))
}

/// Moves this process to Efficiency cores and low-priority disk and network I/O.
#[allow(unsafe_code)]
fn apply_background_qos() -> std::io::Result<()> {
    // SAFETY: `setpriority` takes integers only and changes nothing but this process.
    let status = unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG) };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn main() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let res = rt.block_on(async_main());
    // tokio::io::stdin uses a blocking thread that stays parked if a parent closes after SIGTERM;
    // cap shutdown wait after sockets/jobs/SQLite have cleaned up so exit is always prompt.
    rt.shutdown_timeout(Duration::from_millis(200));
    res
}

async fn async_main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .without_time()
        .init();

    let cli = Cli::parse();
    use ql_apple::profile::{MAX_PROFILE_BYTES, ProtocolProfile};
    if option_env!("QUANTLOADLY_PROFILE_PUBLIC_KEY").is_some() {
        let store = ql_store::StateStore::open_default()?;
        // A damaged, expired or no longer trusted record must not stop the
        // daemon: it keeps the compiled-in profile. The stored version still
        // guards against rollback for later imports.
        match store.get_setting::<(u64, Vec<u8>)>("protocol_profile") {
            Ok(Some((_, bytes))) => match ProtocolProfile::activate_envelope(&bytes) {
                Ok(profile) => {
                    tracing::info!(
                        version = profile.profile_version,
                        "Using stored protocol profile"
                    );
                }
                Err(error) => tracing::warn!(%error, "Ignoring unusable stored protocol profile"),
            },
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "Ignoring unreadable stored protocol profile"),
        }
        if matches!(&cli.command, Command::Serve { .. })
            && option_env!("QUANTLOADLY_PROFILE_URL").is_some()
        {
            tokio::spawn(async move {
                match ProtocolProfile::download_update().await {
                    Ok(Some((version, bytes))) => {
                        let saved = tokio::task::spawn_blocking(move || {
                            store.save_profile_if_newer(version, &bytes)
                        })
                        .await;
                        if !matches!(saved, Ok(Ok(_))) {
                            tracing::warn!("Cannot save protocol update");
                        }
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error,"Retaining current protocol profile"),
                }
            });
        }
    }
    match cli.command {
        Command::Serve {
            stdio,
            socket,
            launchd_socket,
            idle_timeout_secs,
        } => {
            sweep_orphaned_daemon_temp_files();
            let transport = if stdio {
                TransportMode::Stdio
            } else if let Some(name) = launchd_socket {
                TransportMode::LaunchdSocket(name)
            } else if let Some(path) = socket {
                TransportMode::UnixSocket(path)
            } else {
                TransportMode::Stdio
            };

            let cfg = ServerConfig {
                transport,
                idle_timeout: Duration::from_secs(idle_timeout_secs),
                daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            };
            let shutdown = tokio_util::sync::CancellationToken::new();
            let signal_task = spawn_shutdown_signal_watcher(shutdown.clone())?;
            let res = run_server_with_shutdown(cfg, shutdown).await;
            signal_task.abort();
            res?;
        }
        Command::Refresh {
            background_qos,
            force,
            json,
        } => {
            if background_qos.unwrap_or(!force)
                && let Err(error) = apply_background_qos()
            {
                tracing::warn!(%error, "Cannot lower the refresh priority");
            }
            sweep_orphaned_daemon_temp_files();
            let store = ql_store::StateStore::open_default()?;
            let settings: ql_core::AppSettings =
                store.get_setting("app_settings")?.unwrap_or_default();
            if !force && !settings.auto_refresh_enabled {
                info!("auto-refresh disabled in settings; exiting cleanly");
                return Ok(());
            }
            ql_core::sweep_managed_inputs(&store);
            let svc = ql_device::IdeviceService::new();
            let cb: ql_core::StageCallback = std::sync::Arc::new(|p| {
                info!(stage = %p.stage, percent = p.percent, "{}", p.message);
            });
            let cancel = tokio_util::sync::CancellationToken::new();
            let signal_task = spawn_shutdown_signal_watcher(cancel.clone())?;
            let result = async {
                let plan = ql_core::plan_refresh(&store, &settings, &svc, force, None).await?;
                ql_core::execute_refresh(&store, &settings, &svc, cb, cancel, plan).await
            }
            .await;
            signal_task.abort();
            if json {
                println!("{}", refresh_report(&result)?);
            }
            let summary = result?;
            if !json {
                println!("{}", summary.message());
            }
            if summary.refreshed == 0 && summary.failed == 0 {
                if summary.skipped > 0 {
                    eprintln!("Waiting for a connected iPhone or iPad.");
                } else {
                    eprintln!("No eligible apps to refresh.");
                }
            }
            if summary.failed > 0 {
                anyhow::bail!("Refresh incomplete");
            }
        }
        Command::Cli { sub } => {
            use ql_device::{DeviceService, IdeviceService};
            use std::sync::Arc;
            use tokio_util::sync::CancellationToken;

            let svc = IdeviceService::new();
            match sub {
                CliCommand::Devices { json } => {
                    let devices = svc.list_devices().await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&devices)?);
                    } else if devices.is_empty() {
                        println!("No iOS/iPadOS devices connected.");
                    } else {
                        for d in devices {
                            println!(
                                "{} [{}] ({:?}) iOS {} paired={}",
                                d.name,
                                d.udid,
                                d.connection,
                                d.ios_version.as_deref().unwrap_or("?"),
                                d.paired
                            );
                        }
                    }
                }
                CliCommand::InstallSigned {
                    ipa,
                    udid,
                    chunk_mb,
                } => {
                    let target_udid = match udid {
                        Some(u) => u,
                        None => {
                            let devices = svc.list_devices().await?;
                            devices
                                .into_iter()
                                .next()
                                .map(|d| d.udid)
                                .ok_or_else(|| anyhow::anyhow!("no iOS device connected"))?
                        }
                    };
                    let cancel = CancellationToken::new();
                    let cancel_sig = cancel.clone();
                    tokio::spawn(async move {
                        let _ = tokio::signal::ctrl_c().await;
                        cancel_sig.cancel();
                    });
                    let progress = Arc::new(|p: ql_core::StageProgress| {
                        println!("[{}] {}% - {}", p.stage, p.percent, p.message);
                    });
                    let store = ql_store::StateStore::open_default()?;
                    let request = ql_core::JobRequest::signed_install(ipa, target_udid, chunk_mb);
                    if let ql_core::SideloadOutcome::InstalledWithoutRefresh(e) =
                        ql_core::run_sideload_job(request, &store, &svc, progress, cancel).await?
                    {
                        anyhow::bail!("Installed, but refresh state needs attention: {e}");
                    }
                }
                CliCommand::Inspect {
                    ipa,
                    ignore_preflight,
                } => {
                    let report = ql_core::inspect_ipa(ipa, ignore_preflight).await?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                }
                CliCommand::ProfileImport { path } => {
                    use std::io::Read;
                    let mut bytes = Vec::new();
                    std::fs::File::open(path)?
                        .take((MAX_PROFILE_BYTES + 65) as u64)
                        .read_to_end(&mut bytes)?;
                    let p = ProtocolProfile::verify_envelope(
                        &bytes,
                        ProtocolProfile::active()?.profile_version,
                    )?;
                    if !ql_store::StateStore::open_default()?
                        .save_profile_if_newer(p.profile_version, &bytes)?
                    {
                        anyhow::bail!("A newer or equal profile is already installed");
                    }
                    println!(
                        "Imported profile {}. Restart the daemon to activate it.",
                        p.profile_version
                    );
                }
                CliCommand::ProfileStatus => {
                    let p = ProtocolProfile::active()?;
                    println!("{}", serde_json::to_string_pretty(&p)?);
                }
                CliCommand::ProfileReset { confirm } => {
                    if !confirm {
                        anyhow::bail!(
                            "Pass --confirm. The built-in profile is used after the next daemon start."
                        );
                    }
                    if ql_store::StateStore::open_default()?.clear_stored_profile()? {
                        println!(
                            "Removed the imported profile. Restart the daemon to use the built-in profile."
                        );
                    } else {
                        println!("No imported profile was stored; nothing was changed.");
                    }
                }
                CliCommand::VaultRecover { confirm } => {
                    if !confirm {
                        anyhow::bail!(
                            "Pass --confirm. Saved Apple sessions and keys in an unreadable vault must be entered again."
                        );
                    }
                    let vault = ql_store::LocalVaultSecretStore::default_location()?;
                    if vault.quarantine_unreadable()? {
                        println!(
                            "Moved the unreadable vault aside with an .unreadable-* suffix. Sign in again."
                        );
                    } else {
                        println!("The vault opens on this Mac. Nothing was changed.");
                    }
                }
                CliCommand::Status { json, menu } => {
                    let store = ql_store::StateStore::open_default()?;
                    let settings: ql_core::AppSettings =
                        store.get_setting("app_settings")?.unwrap_or_default();
                    let local_udid = ql_device::local_mac::local_mac_udid();
                    let mut managed_apps = if menu {
                        store.menu_apps()?
                    } else {
                        store.list_managed_apps()?
                    };
                    if let Some(local) = local_udid {
                        managed_apps.retain(|app| !local.eq_ignore_ascii_case(&app.device_udid));
                    }
                    for app in &mut managed_apps {
                        if store.install_pending(app)? {
                            app.status = "pending".into();
                        }
                    }
                    let discovered = svc.list_devices().await;
                    let device_discovery_failed = discovered.is_err();
                    let devices = discovered.unwrap_or_default();
                    let due_connected_count =
                        if settings.auto_refresh_enabled && !devices.is_empty() {
                            ql_core::AutoRefreshScheduler::apps_due_for_refresh(
                                &store,
                                chrono::Utc::now(),
                                settings.refresh_window_hours,
                            )?
                            .into_iter()
                            .filter(|app| devices.iter().any(|d| d.udid == app.device_udid))
                            .count()
                        } else {
                            0
                        };
                    let out = DaemonStatusOutput {
                        auto_refresh_enabled: settings.auto_refresh_enabled,
                        refresh_window_hours: settings.refresh_window_hours,
                        due_connected_count,
                        show_menu_bar_icon: settings.show_menu_bar_icon,
                        privacy_mode: settings.privacy_mode,
                        notifications_enabled: settings.notifications_enabled,
                        refresh_results_enabled: settings.refresh_results_enabled,
                        devices,
                        managed_apps: managed_apps
                            .into_iter()
                            .map(|app| RefreshAppStatus {
                                effective_expiry: app.expires_at(),
                                input_unavailable: app.auto_refresh
                                    && !std::path::Path::new(&app.ipa_storage_path).is_file(),
                                app,
                            })
                            .collect(),
                        device_discovery_failed,
                    };
                    if json {
                        use std::io::Write;
                        let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
                        serde_json::to_writer(&mut stdout, &out)?;
                        writeln!(stdout)?;
                        stdout.flush()?;
                    } else {
                        println!(
                            "auto_refresh={} devices={} managed_apps={} due_connected={}",
                            out.auto_refresh_enabled,
                            out.devices.len(),
                            out.managed_apps.len(),
                            out.due_connected_count
                        );
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    #[allow(unsafe_code)]
    fn background_priority_takes_effect() {
        apply_background_qos().unwrap();
        // SAFETY: both calls take integers only and concern this process.
        let (background, restored) = unsafe {
            (
                libc::getpriority(libc::PRIO_DARWIN_PROCESS, 0),
                libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, 0),
            )
        };
        assert_eq!((background, restored), (1, 0));
    }

    #[test]
    fn only_a_scheduled_refresh_runs_in_the_background() {
        let runs_in_background = |arguments: &[&str]| {
            let line = ["quantloadlyd", "refresh"].iter().chain(arguments);
            match Cli::try_parse_from(line).unwrap().command {
                Command::Refresh {
                    background_qos,
                    force,
                    ..
                } => background_qos.unwrap_or(!force),
                other => panic!("parsed {other:?}"),
            }
        };
        assert!(runs_in_background(&[]));
        assert!(!runs_in_background(&["--force"]));
        assert!(runs_in_background(&["--force", "--background-qos", "true"]));
        assert!(!runs_in_background(&["--background-qos", "false"]));
    }

    #[test]
    fn a_refresh_report_names_every_app_or_the_reason() {
        let mut summary = ql_core::RefreshSummary {
            refreshed: 1,
            failed: 1,
            ..Default::default()
        };
        for (name, error_code) in [
            ("Notes", None),
            ("Music", Some(ql_types::ErrorCode::DeviceLocked)),
        ] {
            summary.apps.push(ql_core::RefreshedApp {
                id: name.to_lowercase(),
                name: name.to_owned(),
                error_code,
            });
        }
        assert_eq!(
            refresh_report(&Ok(summary)).unwrap(),
            concat!(
                r#"{"refreshed":1,"failed":1,"skipped":0,"apps":["#,
                r#"{"id":"notes","name":"Notes","error_code":null},"#,
                r#"{"id":"music","name":"Music","error_code":"DEVICE_LOCKED"}]}"#
            )
        );
        let busy = ql_types::QlError::new(ql_types::ErrorCode::DeviceBusy, "private", true);
        assert_eq!(
            refresh_report(&Err(busy)).unwrap(),
            r#"{"error_code":"DEVICE_BUSY"}"#
        );
    }

    #[test]
    fn sweep_removes_only_stale_quantloadly_files() {
        let root = std::env::temp_dir().join(format!("ql-sweep-test-{}", std::process::id()));
        let day = Duration::from_secs(24 * 3600);
        let stale = std::time::SystemTime::now().checked_sub(day * 2).unwrap();
        for name in [
            "ql-job-old",
            "ql-inspect-old",
            "ql-inspect-new",
            "other-old",
        ] {
            std::fs::create_dir_all(root.join(name).join("nested")).unwrap();
        }
        std::fs::write(root.join("ql-signed-old.ipa"), b"fixture").unwrap();
        for name in [
            "ql-job-old",
            "ql-inspect-old",
            "other-old",
            "ql-signed-old.ipa",
        ] {
            let entry = std::fs::File::open(root.join(name)).unwrap();
            entry.set_modified(stale).unwrap();
        }

        sweep_orphaned_temp_files_in(&root);

        let mut left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(left, ["other-old", "ql-inspect-new"]);
    }
}
