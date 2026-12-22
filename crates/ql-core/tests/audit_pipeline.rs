#![allow(clippy::unwrap_used)]

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use ql_core::{
    AppSettings, AutoRefreshScheduler, JobRequest, StageProgress, refresh_due_apps,
    run_sideload_job,
};
use ql_device::{ConnectionKind, DeviceService, DeviceSummary, InstalledAppInfo, ProgressCallback};
use ql_ipa::PatchRecipe;
use ql_ipa::archive::{pack_ipa, unpack_ipa_safe};
use ql_sign::SigningMode;
use ql_store::{ManagedAppRecord, StateStore};
use ql_types::{ErrorCode, QlError};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PHONE: &str = "synthetic-phone";
const BUNDLE_ID: &str = "com.example.auditfixture";
const MEDIA: &[u8] = b"synthetic media resource";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("ql-audit-{}", Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        Self(path)
    }

    fn ipa(&self, version: &str) -> PathBuf {
        let root = self.0.join(format!("source-{version}"));
        let bundle = root.join("Payload/Fixture.app");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join("Info.plist"),
            format!(
                r#"<?xml version="1.0"?><plist version="1.0"><dict>
                <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
                <key>CFBundleExecutable</key><string>Fixture</string>
                <key>CFBundleName</key><string>Fixture</string>
                <key>CFBundleVersion</key><string>{version}</string>
                <key>CFBundleShortVersionString</key><string>{version}</string>
                <key>MinimumOSVersion</key><string>15.0</string>
                <key>UIBackgroundModes</key><array><string>audio</string></array>
                </dict></plist>"#
            ),
        )
        .unwrap();
        std::fs::write(bundle.join("sample-media.bin"), MEDIA).unwrap();
        let source = root.join("main.c");
        std::fs::write(&source, "int main(void) { return 0; }\n").unwrap();
        assert!(
            Command::new("/usr/bin/clang")
                .args(["-arch", "arm64", "-Wl,-no_adhoc_codesign"])
                .arg(source)
                .arg("-o")
                .arg(bundle.join("Fixture"))
                .status()
                .unwrap()
                .success()
        );
        std::fs::remove_file(root.join("main.c")).unwrap();
        let ipa = self.0.join(format!("fixture-{version}.ipa"));
        pack_ipa(&root, &ipa).unwrap();
        ipa
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Device {
    state: Mutex<DeviceState>,
}

#[derive(Default)]
struct DeviceState {
    events: Vec<String>,
    staged_paths: Vec<PathBuf>,
    installed_ipa: Vec<u8>,
    installed_bundle_id: Option<String>,
    data_marker: Option<(String, String)>,
    fail_after_upload: bool,
    transport: Option<ConnectionKind>,
}

#[async_trait::async_trait]
impl DeviceService for Device {
    async fn list_devices(&self) -> Result<Vec<DeviceSummary>, QlError> {
        let mut state = self.state.lock().unwrap();
        state.events.push("discover".to_owned());
        Ok(state
            .transport
            .iter()
            .map(|connection| DeviceSummary {
                udid: PHONE.to_owned(),
                name: "Fixture".to_owned(),
                connection: *connection,
                product_type: None,
                ios_version: None,
                architecture: None,
                paired: true,
                developer_mode_enabled: Some(true),
            })
            .collect())
    }

    async fn install_signed_ipa(
        &self,
        udid: &str,
        ipa: &Path,
        chunk_mb: usize,
        progress: ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        assert_eq!(udid, PHONE);
        assert_eq!(chunk_mb, 3);
        let mut state = self.state.lock().unwrap();
        let transport = state.transport.unwrap();
        state.events.push(format!("upload:{transport:?}"));
        state.staged_paths.push(ipa.to_owned());
        let bytes = std::fs::read(ipa).unwrap();
        progress(ql_device::InstallProgress {
            stage: "uploading".to_owned(),
            percent: 100,
            message: "fixture upload finished".to_owned(),
        });
        if cancel.is_cancelled() {
            return Err(QlError::new(
                ErrorCode::JobCancelled,
                "fixture cancelled",
                false,
            ));
        }
        if state.fail_after_upload {
            return Err(QlError::new(
                ErrorCode::DeviceTransportError,
                "fixture disconnected after upload",
                true,
            ));
        }
        state.events.push(format!("install:{transport:?}"));
        let fixture = Fixture::new();
        let app = unpack_ipa_safe(ipa, &fixture.0.join("installed")).unwrap();
        state.installed_bundle_id =
            Some(ql_ipa::analyze_app_bundle(&app, false).unwrap().bundle_id);
        state.installed_ipa = bytes;
        Ok(())
    }

    async fn list_installed_apps(&self, _: &str) -> Result<Vec<InstalledAppInfo>, QlError> {
        panic!("unexpected app listing");
    }

    async fn export_pairing_file(&self, _: &str) -> Result<Vec<u8>, QlError> {
        panic!("unexpected pairing export");
    }

    async fn inject_pairing_file(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &[u8],
    ) -> Result<(), QlError> {
        panic!("unexpected pairing injection");
    }
}

fn request(ipa_path: PathBuf, signing_mode: SigningMode) -> JobRequest {
    JobRequest {
        ipa_path,
        target_udid: Some(PHONE.to_owned()),
        install_on_local_mac: false,
        signing_mode,
        export_path: None,
        export_signed: false,
        apple_id: None,
        team_id: None,
        refresh: None,
        p12_path: None,
        p12_password: None,
        reuse_development_p12: false,
        mobileprovision_path: None,
        plugin_profiles: Default::default(),
        expected_source_id: None,
        custom_entitlements_path: None,
        recipe: PatchRecipe::default(),
        auto_refresh: false,
        ignore_preflight_errors: false,
        dynamic_upload: false,
        upload_chunk_mb: 3,
    }
}

#[tokio::test]
async fn normal_install_retries_the_same_identity_after_a_transport_failure() {
    let fixture = Fixture::new();
    let first = fixture.ipa("1");
    let second = fixture.ipa("2");
    let device = Device::default();
    device.state.lock().unwrap().transport = Some(ConnectionKind::Usb);
    let store = StateStore::open_in_memory().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&recorded);
    let progress: ql_core::StageCallback = Arc::new(move |stage: StageProgress| {
        capture.lock().unwrap().push(stage);
    });

    let run = |ipa| {
        tokio::time::timeout(
            Duration::from_secs(5),
            run_sideload_job(
                request(ipa, SigningMode::NormalInstall),
                &store,
                &device,
                Arc::clone(&progress),
                CancellationToken::new(),
            ),
        )
    };
    run(first.clone()).await.unwrap().unwrap();
    let marker = "created in the mock app after USB install";
    {
        let mut state = device.state.lock().unwrap();
        assert_eq!(state.installed_ipa, std::fs::read(&first).unwrap());
        assert_eq!(state.installed_bundle_id.as_deref(), Some(BUNDLE_ID));
        state.data_marker = Some((BUNDLE_ID.to_owned(), marker.to_owned()));
        state.transport = Some(ConnectionKind::Wifi);
        state.fail_after_upload = true;
    }
    let error = run(second.clone()).await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::DeviceTransportError);
    assert_eq!(
        device.state.lock().unwrap().installed_ipa,
        std::fs::read(&first).unwrap()
    );
    assert_eq!(
        recorded
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.terminal)
            .count(),
        1
    );
    device.state.lock().unwrap().fail_after_upload = false;
    run(second.clone()).await.unwrap().unwrap();
    let state = device.state.lock().unwrap();
    assert_eq!(state.installed_ipa, std::fs::read(&second).unwrap());
    let (marker_bundle, marker_value) = state.data_marker.as_ref().unwrap();
    assert_eq!(state.installed_bundle_id.as_ref(), Some(marker_bundle));
    assert_eq!(marker_value, marker);
    assert_eq!(
        state.events,
        [
            "upload:Usb",
            "install:Usb",
            "upload:Wifi",
            "upload:Wifi",
            "install:Wifi"
        ]
    );
    assert_eq!(
        recorded
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.terminal)
            .count(),
        2
    );
    assert!(store.list_managed_apps().unwrap().is_empty());
}

#[tokio::test]
async fn cancelled_staged_install_cleans_the_host_ipa_and_retries() {
    let fixture = Fixture::new();
    let ipa = fixture.ipa("1");
    let device = Device::default();
    device.state.lock().unwrap().transport = Some(ConnectionKind::Wifi);
    let store = StateStore::open_in_memory().unwrap();
    let cancellation = CancellationToken::new();
    let cancellation_from_progress = cancellation.clone();
    let stop_on_upload: ql_core::StageCallback = Arc::new(move |progress| {
        if progress.stage == "uploading" {
            cancellation_from_progress.cancel();
        }
    });
    let run = |callback, cancellation| {
        tokio::time::timeout(
            Duration::from_secs(10),
            run_sideload_job(
                request(ipa.clone(), SigningMode::AdHocSign),
                &store,
                &device,
                callback,
                cancellation,
            ),
        )
    };
    let failure = run(stop_on_upload, cancellation)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::JobCancelled);
    {
        let state = device.state.lock().unwrap();
        assert_eq!(state.events, ["upload:Wifi"]);
        assert!(state.installed_ipa.is_empty());
        assert_ne!(state.staged_paths[0], ipa);
        assert!(!state.staged_paths[0].exists());
    }
    run(Arc::new(|_| {}), CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let state = device.state.lock().unwrap();
    assert_eq!(state.events, ["upload:Wifi", "upload:Wifi", "install:Wifi"]);
    assert_eq!(state.installed_bundle_id.as_deref(), Some(BUNDLE_ID));
    assert!(state.staged_paths.iter().all(|path| !path.exists()));
    assert!(ipa.is_file());
    assert!(store.list_managed_apps().unwrap().is_empty());
}

#[tokio::test]
async fn export_preserves_media_and_applies_only_requested_override() {
    let fixture = Fixture::new();
    let input = fixture.ipa("1");
    let original = std::fs::read(&input).unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let device = Device::default();
    for signed in [false, true] {
        let output = fixture.0.join(format!("export-{signed}.ipa"));
        let mut req = request(input.clone(), SigningMode::ExportIpa);
        req.export_path = Some(output.clone());
        req.export_signed = signed;
        if signed {
            req.recipe
                .info_plist_overrides
                .insert("QLAuditFlag".to_owned(), serde_json::json!("enabled"));
        }
        tokio::time::timeout(
            Duration::from_secs(15),
            run_sideload_job(
                req,
                &store,
                &device,
                Arc::new(|_| {}),
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let app = unpack_ipa_safe(&output, &fixture.0.join(format!("unpacked-{signed}"))).unwrap();
        let source = fixture.0.join("source-1/Payload/Fixture.app");
        assert_eq!(std::fs::read(app.join("sample-media.bin")).unwrap(), MEDIA);
        let info = ql_core::inspect_ipa(output, false).await.unwrap();
        assert_eq!(info.bundle_id, BUNDLE_ID);
        let plist = std::fs::read_to_string(app.join("Info.plist")).unwrap();
        assert!(plist.contains("<string>audio</string>"));
        assert_eq!(plist.contains("QLAuditFlag"), signed);
        if signed {
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&app)
                    .status()
                    .unwrap()
                    .success()
            );
            let local = ql_device::local_mac::install_wrapped_ios_app(
                &app,
                &fixture.0.join("local-install"),
            )
            .unwrap();
            let inner = local.join("Wrapper/Fixture.app");
            assert_eq!(
                std::fs::read(inner.join("sample-media.bin")).unwrap(),
                MEDIA
            );
            assert_eq!(
                std::fs::read(inner.join("Info.plist")).unwrap(),
                plist.as_bytes()
            );
            assert_eq!(
                std::fs::read_link(local.join("WrappedBundle")).unwrap(),
                Path::new("Wrapper/Fixture.app")
            );
        } else {
            assert_eq!(
                std::fs::read(app.join("Fixture")).unwrap(),
                std::fs::read(source.join("Fixture")).unwrap()
            );
        }
    }
    assert_eq!(std::fs::read(input).unwrap(), original);
    assert!(device.state.lock().unwrap().events.is_empty());
}

#[tokio::test]
async fn p12_export_rejects_wrong_password_then_signs_with_explicit_identity() {
    let fixture = Fixture::new();
    let input = fixture.ipa("1");
    let key = fixture.0.join("fixture.key");
    let cert = fixture.0.join("fixture.crt");
    let p12 = fixture.0.join("fixture.p12");
    let generated = Command::new("/usr/bin/openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=Quantloadly offline fixture",
            "-out",
        ])
        .arg(&cert)
        .arg("-keyout")
        .arg(&key)
        .output()
        .unwrap();
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let bundled = Command::new("/usr/bin/openssl")
        .args([
            "pkcs12",
            "-export",
            "-keypbe",
            "PBE-SHA1-3DES",
            "-certpbe",
            "PBE-SHA1-3DES",
            "-macalg",
            "sha1",
            "-passout",
            "pass:synthetic-fixture",
            "-in",
        ])
        .arg(&cert)
        .arg("-inkey")
        .arg(&key)
        .arg("-out")
        .arg(&p12)
        .output()
        .unwrap();
    assert!(
        bundled.status.success(),
        "{}",
        String::from_utf8_lossy(&bundled.stderr)
    );

    let output = fixture.0.join("certificate-signed.ipa");
    let store = StateStore::open_in_memory().unwrap();
    let device = Device::default();
    let mut req = request(input, SigningMode::ExportIpa);
    req.export_path = Some(output.clone());
    req.export_signed = true;
    req.p12_path = Some(p12);
    req.p12_password = Some(ql_types::SecretString::new(
        "wrong fixture password".to_owned(),
    ));
    let run = |req| {
        tokio::time::timeout(
            Duration::from_secs(15),
            run_sideload_job(
                req,
                &store,
                &device,
                Arc::new(|_| {}),
                CancellationToken::new(),
            ),
        )
    };
    assert!(run(req.clone()).await.unwrap().is_err());
    assert!(!output.exists());
    req.p12_password = Some(ql_types::SecretString::new("synthetic-fixture".to_owned()));
    run(req).await.unwrap().unwrap();
    let app = unpack_ipa_safe(&output, &fixture.0.join("certificate-signed")).unwrap();
    let identity = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=2"])
        .arg(&app)
        .output()
        .unwrap();
    assert!(
        identity.status.success(),
        "{}",
        String::from_utf8_lossy(&identity.stderr)
    );
    let expected_cert = Command::new("/usr/bin/openssl")
        .args(["x509", "-outform", "der", "-in"])
        .arg(&cert)
        .output()
        .unwrap();
    assert!(expected_cert.status.success());
    assert!(!expected_cert.stdout.is_empty());
    let macho = std::fs::read(app.join("Fixture")).unwrap();
    assert!(
        macho
            .windows(expected_cert.stdout.len())
            .any(|der| der == expected_cert.stdout),
        "the Mach-O signature did not include the selected fixture certificate"
    );
    assert!(!String::from_utf8_lossy(&identity.stderr).contains("Signature=adhoc"));
    assert!(device.state.lock().unwrap().events.is_empty());
}

fn managed(path: &Path, now: DateTime<Utc>) -> ManagedAppRecord {
    ManagedAppRecord {
        id: format!("{PHONE}:{BUNDLE_ID}"),
        device_udid: PHONE.to_owned(),
        apple_id: "fixture@example.invalid".to_owned(),
        team_id: "SYNTHETIC".to_owned(),
        original_bundle_id: BUNDLE_ID.to_owned(),
        signed_bundle_id: BUNDLE_ID.to_owned(),
        app_name: "Fixture".to_owned(),
        ipa_storage_path: path.to_str().unwrap().to_owned(),
        recipe_json: serde_json::to_string(&PatchRecipe::default()).unwrap(),
        signing_mode: "apple_id_sideload".to_owned(),
        cert_expires_at: Some(now + TimeDelta::hours(2)),
        profile_expires_at: now + TimeDelta::days(5),
        auto_refresh: true,
        last_refreshed_at: Some(now - TimeDelta::hours(12)),
        last_error: None,
        status: "active".to_owned(),
    }
}

#[test]
fn scheduler_uses_certificate_deadline_and_includes_exact_boundaries() {
    let now = DateTime::parse_from_rfc3339("2030-01-11T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let store = StateStore::open_in_memory().unwrap();
    let mut app = managed(Path::new("unused.ipa"), now);
    store.upsert_managed_app(&app).unwrap();
    assert!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, now, 1)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, now, 2).unwrap(),
        std::slice::from_ref(&app)
    );
    app.last_refreshed_at = Some(now - TimeDelta::hours(12) + TimeDelta::seconds(1));
    store.upsert_managed_app(&app).unwrap();
    assert!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, now, 2)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn disabled_auto_refresh_does_not_discover_devices_or_touch_due_apps() {
    let fixture = Fixture::new();
    let store = StateStore::open_in_memory().unwrap();
    let now = Utc::now();
    let mut app = managed(&fixture.0.join("unavailable.ipa"), now);
    app.last_refreshed_at = Some(now - TimeDelta::hours(13));
    store.upsert_managed_app(&app).unwrap();
    let device = Device::default();
    device.state.lock().unwrap().transport = Some(ConnectionKind::Wifi);
    let settings = AppSettings {
        auto_refresh_enabled: false,
        ..AppSettings::default()
    };
    assert_eq!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, now, settings.refresh_window_hours)
            .unwrap(),
        std::slice::from_ref(&app)
    );
    assert_eq!(
        refresh_due_apps(
            &store,
            &settings,
            &device,
            Arc::new(|_| panic!("disabled refresh emitted progress")),
            CancellationToken::new(),
            false,
        )
        .await
        .unwrap(),
        0
    );
    assert!(device.state.lock().unwrap().events.is_empty());
    assert_eq!(store.managed_app(&app.id).unwrap(), Some(app));
}

#[tokio::test]
async fn refresh_losing_phone_after_discovery_never_starts_signing_either_app() {
    check_refresh_disconnect(false).await;
}

#[tokio::test]
async fn corrupt_retry_does_not_abort_forced_refresh_after_disconnect() {
    check_refresh_disconnect(true).await;
}

async fn check_refresh_disconnect(corrupt_retry: bool) {
    let fixture = Fixture::new();
    let store = StateStore::open(&fixture.0.join("state.db")).unwrap();
    let path = fixture.0.join("unused.ipa");
    std::fs::write(&path, b"must not unpack").unwrap();
    let app = managed(&path, Utc::now());
    store.upsert_managed_app(&app).unwrap();
    let mut other = app.clone();
    other.id.push_str(".second");
    other.original_bundle_id.push_str(".second");
    other.signed_bundle_id.push_str(".second");
    store.upsert_managed_app(&other).unwrap();
    if corrupt_retry {
        store
            .set_setting(&format!("refresh_retry:{}", app.id), &"invalid")
            .unwrap();
    }
    let device = Device::default();
    device.state.lock().unwrap().transport = Some(ConnectionKind::Wifi);
    let settings = AppSettings::default();
    let plan = ql_core::plan_refresh(&store, &settings, &device, true, None)
        .await
        .unwrap();
    assert_eq!(plan.candidates.len(), 2);
    device.state.lock().unwrap().transport = None;
    let summary = ql_core::execute_refresh(
        &store,
        &settings,
        &device,
        Arc::new(|p| {
            assert!(
                matches!(
                    p.stage.as_str(),
                    "connecting" | "refreshing" | "refresh_incomplete"
                ),
                "unexpected stage {}",
                p.stage
            );
        }),
        CancellationToken::new(),
        plan,
    )
    .await
    .unwrap();
    assert_eq!((summary.refreshed, summary.failed), (0, 2));
    assert_eq!(
        device.state.lock().unwrap().events,
        ["discover", "discover", "discover"]
    );
    for saved in store.list_managed_apps().unwrap() {
        assert_eq!(saved.status, "active");
        assert_eq!(saved.last_refreshed_at, app.last_refreshed_at);
        assert!(!store.install_pending(&saved).unwrap());
        assert!(saved.last_error.unwrap().contains("disconnected"));
    }
    assert!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, Utc::now(), 24)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn refresh_missing_source_preserves_identity_and_dates_and_stops_retrying() {
    let fixture = Fixture::new();
    let store = StateStore::open(&fixture.0.join("state.db")).unwrap();
    let app = managed(&fixture.0.join("unavailable.ipa"), Utc::now());
    store.upsert_managed_app(&app).unwrap();
    let device = Device::default();
    let settings = AppSettings::default();
    let refresh = || {
        tokio::time::timeout(
            Duration::from_secs(5),
            refresh_due_apps(
                &store,
                &settings,
                &device,
                Arc::new(|_| {}),
                CancellationToken::new(),
                true,
            ),
        )
    };
    assert_eq!(refresh().await.unwrap().unwrap(), 0);
    assert_eq!(
        store.list_managed_apps().unwrap(),
        std::slice::from_ref(&app)
    );
    device.state.lock().unwrap().transport = Some(ConnectionKind::Wifi);
    assert_eq!(refresh().await.unwrap().unwrap(), 0);
    let persisted = store.list_managed_apps().unwrap().pop().unwrap();
    assert_eq!(persisted.status, "fatal_error");
    assert!(
        persisted
            .last_error
            .as_deref()
            .unwrap()
            .contains("IPA file missing")
    );
    assert_eq!(
        persisted,
        ManagedAppRecord {
            status: persisted.status.clone(),
            last_error: persisted.last_error.clone(),
            ..app.clone()
        }
    );
    assert_eq!(refresh().await.unwrap().unwrap(), 0);
    assert_eq!(
        device.state.lock().unwrap().events,
        ["discover", "discover"]
    );

    // Only an explicit request for this app retries it, and only when forced.
    for (force, id, expected) in [
        (true, Some(app.id.as_str()), 1),
        (true, Some("another"), 0),
        (true, None, 0),
        (false, Some(app.id.as_str()), 0),
    ] {
        let plan = ql_core::plan_refresh(&store, &settings, &device, force, id)
            .await
            .unwrap();
        assert_eq!(plan.candidates.len(), expected, "{force} {id:?}");
    }
}

#[tokio::test]
async fn replacement_pauses_only_the_matching_device_and_never_reverts_to_old_bytes() {
    let dir = Fixture::new();
    let first = dir.ipa("1");
    let second = dir.ipa("2");
    let db = dir.0.join("state.db");
    let store = StateStore::open(&db).unwrap();
    let app = managed(&first, Utc::now());
    let other = ManagedAppRecord {
        id: "other".into(),
        device_udid: "second".into(),
        ..app.clone()
    };
    store.upsert_managed_app(&app).unwrap();
    store.upsert_managed_app(&other).unwrap();
    let device = Device::default();
    device.state.lock().unwrap().transport = Some(ConnectionKind::Usb);
    device.state.lock().unwrap().fail_after_upload = true;
    let run = || {
        run_sideload_job(
            request(second.clone(), SigningMode::NormalInstall),
            &store,
            &device,
            Arc::new(|_| {}),
            CancellationToken::new(),
        )
    };
    assert!(run().await.is_err());
    assert_eq!(store.managed_app(&app.id).unwrap(), Some(app.clone()));
    assert!(!store.install_pending(&app).unwrap());
    device.state.lock().unwrap().fail_after_upload = false;
    run().await.unwrap();
    assert_eq!(
        device.state.lock().unwrap().installed_ipa,
        std::fs::read(second).unwrap()
    );
    drop(store);
    let store = StateStore::open(&db).unwrap();
    let replaced = store.managed_app(&app.id).unwrap().unwrap();
    assert_eq!(replaced.status, "replaced");
    assert!(!replaced.auto_refresh && first.is_file());
    assert!(store.set_managed_app_auto_refresh(&app.id, true).is_err());
    assert_eq!(store.managed_app(&other.id).unwrap(), Some(other));
    for force in [false, true] {
        let plan = ql_core::plan_refresh(&store, &AppSettings::default(), &device, force, None)
            .await
            .unwrap();
        assert!(plan.candidates.is_empty());
        assert_eq!(plan.disconnected, 1);
    }
}

#[tokio::test]
async fn busy_refresh_is_an_error_and_pending_apps_are_not_forced() {
    let dir = Fixture::new();
    let db = dir.0.join("state.db");
    let store = StateStore::open(&db).unwrap();
    let other = StateStore::open(&db).unwrap();
    let app = managed(&dir.0.join("missing"), Utc::now());
    store.upsert_managed_app(&app).unwrap();
    let device = Device::default();
    device.state.lock().unwrap().transport = Some(ConnectionKind::Usb);
    let settings = AppSettings::default();
    let guard = other.try_refresh_guard().unwrap().unwrap();
    let result = refresh_due_apps(
        &store,
        &settings,
        &device,
        Arc::new(|_| {}),
        CancellationToken::new(),
        true,
    )
    .await;
    assert_eq!(result.unwrap_err().code, ErrorCode::DeviceBusy);
    drop(guard);
    store.begin_install(&ql_core::from_managed(&app)).unwrap();
    for force in [false, true] {
        let plan = ql_core::plan_refresh(&other, &settings, &device, force, Some(&app.id))
            .await
            .unwrap();
        assert!(plan.candidates.is_empty());
    }
}

#[tokio::test]
async fn normal_install_refuses_a_second_id_for_a_previously_signed_app() {
    let dir = Fixture::new();
    let ipa = dir.ipa("2");
    let store = StateStore::open_in_memory().unwrap();
    let app = ManagedAppRecord {
        signed_bundle_id: format!("{BUNDLE_ID}.TEAM"),
        ..managed(&ipa, Utc::now())
    };
    store.upsert_managed_app(&app).unwrap();
    let device = Device::default();
    let error = run_sideload_job(
        request(ipa, SigningMode::NormalInstall),
        &store,
        &device,
        Arc::new(|_| {}),
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AppleSigningIdentityChanged);
    assert!(device.state.lock().unwrap().events.is_empty());
    assert_eq!(store.managed_app(&app.id).unwrap(), Some(app));
}
