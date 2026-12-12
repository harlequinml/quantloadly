//! `quantloadlyd` — unified Rust binary acting as CLI, launchd background daemon, and GUI IPC backend.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};
use ql_ipc::{ServerConfig, TransportMode, run_server};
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
        /// Demote process to macOS background E-core QoS (`PRIO_DARWIN_BG`).
        #[arg(long, default_value_t = true)]
        background_qos: bool,

        /// Refresh all auto-refresh apps on connected iOS devices even if not yet due.
        #[arg(long, default_value_t = false)]
        force: bool,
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
    /// Print compiled-in Apple protocol-profile status.
    ProfileStatus,
    /// Print current Auto-Refresh settings, connected iOS devices, and managed apps.
    Status {
        /// Output JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(serde::Serialize)]
struct DaemonStatusOutput {
    auto_refresh_enabled: bool,
    refresh_interval_minutes: Option<i64>,
    refresh_window_hours: i64,
    due_connected_count: usize,
    show_menu_bar_icon: bool,
    privacy_mode: bool,
    notifications_enabled: bool,
    devices: Vec<ql_device::DeviceSummary>,
    managed_apps: Vec<RefreshAppStatus>,
    device_discovery_failed: bool,
}

#[derive(serde::Serialize)]
struct RefreshAppStatus {
    #[serde(flatten)]
    app: ql_store::ManagedAppRecord,
    input_unavailable: bool,
    effective_expiry: chrono::DateTime<chrono::Utc>,
}

#[allow(unsafe_code)]
fn apply_background_qos() {
    #[cfg(target_os = "macos")]
    unsafe {
        // Demote to Efficiency cores and low-priority disk/network I/O.
        let _ = libc::setpriority(libc::PRIO_DARWIN_BG, 0, 1);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .without_time()
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Serve {
            stdio,
            socket,
            launchd_socket,
            idle_timeout_secs,
        } => {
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
            run_server(cfg).await?;
        }
        Command::Refresh {
            background_qos,
            force,
        } => {
            if background_qos {
                apply_background_qos();
            }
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
            let mut terminate =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            let on_terminate = cancel.clone();
            let signal_task = tokio::spawn(async move {
                if terminate.recv().await.is_some() {
                    on_terminate.cancel();
                }
            });
            let plan = ql_core::plan_refresh(&store, &settings, &svc, force, None).await?;
            let result = ql_core::execute_refresh(&store, &settings, &svc, cb, cancel, plan).await;
            signal_task.abort();
            let summary = result?;
            println!("{}", summary.message());
            if summary.refreshed == 0 && summary.failed == 0 {
                if summary.skipped > 0 {
                    eprintln!("Waiting for a connected iPhone or iPad.");
                } else {
                    eprintln!("No eligible apps to refresh.");
                }
            }
            if summary.failed > 0 || summary.skipped > 0 {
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
                CliCommand::ProfileStatus => {
                    let p = ql_apple::profile::ProtocolProfile::compiled_default()?;
                    println!("{}", serde_json::to_string_pretty(&p)?);
                }
                CliCommand::Status { json } => {
                    let store = ql_store::StateStore::open_default()?;
                    let settings: ql_core::AppSettings =
                        store.get_setting("app_settings")?.unwrap_or_default();
                    let local_udid = ql_device::local_mac::local_mac_udid();
                    let mut managed_apps: Vec<ql_store::ManagedAppRecord> = store
                        .list_managed_apps()?
                        .into_iter()
                        .filter(|a| local_udid.as_deref() != Some(a.device_udid.as_str()))
                        .collect();
                    for app in &mut managed_apps {
                        if store.install_pending(app)? {
                            app.status = "pending".into();
                        }
                    }
                    let discovered = svc.list_devices().await;
                    let device_discovery_failed = discovered.is_err();
                    let devices = discovered.unwrap_or_default();
                    let due_connected_count = if settings.auto_refresh_enabled {
                        ql_core::AutoRefreshScheduler::apps_due_for_refresh_with_interval(
                            &store,
                            chrono::Utc::now(),
                            settings.refresh_window_hours,
                            settings.refresh_interval_minutes,
                        )?
                        .into_iter()
                        .filter(|app| devices.iter().any(|d| d.udid == app.device_udid))
                        .count()
                    } else {
                        0
                    };
                    let out = DaemonStatusOutput {
                        auto_refresh_enabled: settings.auto_refresh_enabled,
                        refresh_interval_minutes: settings.refresh_interval_minutes,
                        refresh_window_hours: settings.refresh_window_hours,
                        due_connected_count,
                        show_menu_bar_icon: settings.show_menu_bar_icon,
                        privacy_mode: settings.privacy_mode,
                        notifications_enabled: settings.notifications_enabled,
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
                        println!("{}", serde_json::to_string(&out)?);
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
