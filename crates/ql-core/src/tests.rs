use std::collections::HashSet;

use super::*;
use crate::refresh::{RefreshRetry, record_refresh_retry, retry_key};
use chrono::{DateTime, Duration};

#[test]
fn remote_anisette_defaults_on_and_preserves_saved_permissions() {
    let defaults = AppSettings::default();
    assert!(defaults.has_remote_consent());
    let mut saved = serde_json::to_value(defaults).unwrap();
    saved["remote_consent_accepted"] = serde_json::json!(false);
    assert!(
        !serde_json::from_value::<AppSettings>(saved.clone())
            .unwrap()
            .has_remote_consent()
    );
    saved
        .as_object_mut()
        .unwrap()
        .remove("remote_consent_accepted");
    assert!(
        !serde_json::from_value::<AppSettings>(saved.clone())
            .unwrap()
            .has_remote_consent()
    );
    saved["remote_consent_accepted"] = serde_json::json!(true);
    assert!(
        serde_json::from_value::<AppSettings>(saved.clone())
            .unwrap()
            .has_remote_consent()
    );
    for version in [0, 1, 3] {
        saved["remote_consent_revision"] = serde_json::json!(version);
        assert!(
            !serde_json::from_value::<AppSettings>(saved.clone())
                .unwrap()
                .has_remote_consent()
        );
    }
    saved
        .as_object_mut()
        .unwrap()
        .remove("remote_consent_revision");
    assert!(
        !serde_json::from_value::<AppSettings>(saved)
            .unwrap()
            .has_remote_consent()
    );
}

#[test]
fn legacy_intervals_no_longer_override_expiry() {
    let store = StateStore::open_in_memory().unwrap();
    let mut app = sample_app("legacy", 144, "active", true);
    app.last_refreshed_at = None;
    app.cert_expires_at = None;
    for minutes in [1, 5, 60] {
        let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
        saved["refresh_interval_minutes"] = serde_json::json!(minutes);
        saved["refresh_window_hours"] = serde_json::json!(6);
        saved["auto_refresh_enabled"] = serde_json::json!(true);
        let settings: AppSettings = serde_json::from_value(saved).unwrap();
        assert_eq!(
            next_refresh(&store, &app, &settings).unwrap(),
            Some(app.expires_at() - Duration::hours(6))
        );
        assert!(
            serde_json::to_value(settings)
                .unwrap()
                .get("refresh_interval_minutes")
                .is_none()
        );
    }
}

#[test]
fn refresh_threshold_defaults_to_120_hours_and_preserves_saved_value() {
    let defaults = AppSettings::default();
    assert_eq!(defaults.refresh_window_hours, 120);

    let mut saved = serde_json::to_value(&defaults).unwrap();
    assert_eq!(
        serde_json::from_value::<AppSettings>(saved.clone())
            .unwrap()
            .refresh_window_hours,
        120
    );

    saved
        .as_object_mut()
        .unwrap()
        .remove("refresh_window_hours");
    assert_eq!(
        serde_json::from_value::<AppSettings>(saved.clone())
            .unwrap()
            .refresh_window_hours,
        120
    );

    saved["refresh_window_hours"] = serde_json::json!(48);
    assert_eq!(
        serde_json::from_value::<AppSettings>(saved)
            .unwrap()
            .refresh_window_hours,
        48
    );

    let store = StateStore::open_in_memory().unwrap();
    let now = Utc::now();
    let mut due_app = sample_app("due-120", 120, "active", true);
    due_app.profile_expires_at = now + Duration::hours(120);
    let mut fresh_app = sample_app("fresh-144", 144, "active", true);
    fresh_app.profile_expires_at = now + Duration::hours(144);
    store.upsert_managed_app(&due_app).unwrap();
    store.upsert_managed_app(&fresh_app).unwrap();

    let due =
        AutoRefreshScheduler::apps_due_for_refresh(&store, now, defaults.refresh_window_hours)
            .unwrap();
    assert_eq!(due, vec![due_app]);
}
#[test]
fn selecting_an_apple_team_and_renewing_ids_is_order_independent() {
    let alpha = DeveloperTeam {
        team_id: "ALPHA".into(),
        name: "Alpha".into(),
        is_paid: false,
    };
    let beta = DeveloperTeam {
        team_id: "BETA".into(),
        name: "Beta".into(),
        is_paid: true,
    };
    for teams in [
        vec![alpha.clone(), beta.clone()],
        vec![beta.clone(), alpha.clone()],
    ] {
        assert_eq!(select_team(&teams, Some("ALPHA")).unwrap(), &alpha);
        assert_eq!(
            select_team(&teams, None).unwrap_err().code,
            ErrorCode::AppleTeamSelectionRequired
        );
    }
    assert_eq!(
        select_team(&[beta], Some("ALPHA")).unwrap_err().code,
        ErrorCode::AppleSigningIdentityChanged
    );

    let mut app = sample_app("fixture", 24, "active", true);
    app.signed_bundle_id = "com.fixture.ALPHA".to_owned();
    let extensions =
        BTreeMap::from([("PlugIns/Demo.appex".into(), "com.fixture.ALPHA.demo".into())]);
    let identity = RefreshIdentity {
        app,
        revision: "fixture".to_owned(),
        extensions: Some(extensions.clone()),
        cached_inputs: true,
        imported_key: None,
    };
    identity
        .validate_bundle("com.fixture.ALPHA", &extensions)
        .unwrap();
    assert!(
        identity
            .validate_bundle("com.fixture.BETA", &extensions)
            .is_err()
    );
    assert!(
        identity
            .validate_bundle("com.fixture.ALPHA", &BTreeMap::new())
            .is_err()
    );
}

#[test]
fn signing_plan_does_not_treat_a_configured_p12_as_an_implicit_install_mode() {
    let mut request: JobRequest = serde_json::from_value(serde_json::json!({
        "ipa_path": "fixture.ipa", "target_udid": "fixture", "install_on_local_mac": false,
        "signing_mode": "ad_hoc_sign", "export_signed": false, "p12_path": "fixture.p12",
        "recipe": PatchRecipe::default(), "auto_refresh": false, "ignore_preflight_errors": false,
        "upload_chunk_mb": 1,
    }))
    .unwrap();
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::AdHoc);
    request.signing_mode = SigningMode::NormalInstall;
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::Original);
    request.signing_mode = SigningMode::Pkcs12;
    assert_eq!(
        request.signing_plan().unwrap_err().code,
        ErrorCode::ConfigInvalid
    );
    request.mobileprovision_path = Some("fixture.mobileprovision".into());
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::Pkcs12);
    request.signing_mode = SigningMode::AppleIdSideload;
    request.apple_id = Some("fixture@example.invalid".into());
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::AppleId);
    request.reuse_development_p12 = true;
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::AppleId);
    request.signing_mode = SigningMode::ExportIpa;
    request.export_path = Some("export.ipa".into());
    request.export_signed = true;
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::AppleId);
    request.reuse_development_p12 = false;
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::Pkcs12);
    request.export_signed = false;
    assert_eq!(request.signing_plan().unwrap(), SigningPlan::Unsigned);
}

#[tokio::test]
async fn login_does_not_start_networking_when_remote_anisette_is_disabled() {
    let store = StateStore::open_in_memory().unwrap();
    let settings = AppSettings {
        remote_consent_accepted: false,
        ..AppSettings::default()
    };
    let result = start_apple_login(
        &store,
        &settings,
        "fixture@example.invalid",
        &SecretString::new("fixture".to_owned()),
        false,
    )
    .await;
    assert!(matches!(result, Err(error) if error.code == ErrorCode::RemoteAnisetteConsentRequired));
    assert!(
        store
            .get_setting::<serde_json::Value>("anisette_v3_state")
            .unwrap()
            .is_none()
    );
}

#[test]
fn sign_in_starts_with_the_server_that_worked_last() {
    use crate::authentication::last_server_first;

    let order = |last| last_server_first(["a", "b", "c"].map(str::to_owned).to_vec(), last);
    assert_eq!(order(Some("b")), ["b", "a", "c"]);
    // A server that the settings no longer list is not used.
    assert_eq!(order(Some("removed")), ["a", "b", "c"]);
    assert_eq!(order(None), ["a", "b", "c"]);
}

#[test]
fn a_fault_after_an_accepted_code_ends_the_sign_in() {
    use crate::authentication::after_accepted_code;

    let busy =
        QlError::new(ErrorCode::AppleGrandSlamUnavailable, "busy", true).with_raw_code("HTTP_503");
    let ended = after_accepted_code(busy);
    assert_eq!(ended.code, ErrorCode::AppleSessionExpired);
    assert!(!ended.retryable);
    assert!(ended.message.contains("busy"));
    for code in [
        ErrorCode::AppleAccountLocked,
        ErrorCode::AppleInvalidCredentials,
        ErrorCode::AppleSignInPaused,
    ] {
        let error = QlError::new(code, "refused", false);
        assert_eq!(after_accepted_code(error.clone()), error);
    }
}

#[test]
fn sign_in_changes_servers_only_when_that_can_help() {
    use crate::authentication::ServerSearch;
    use std::time::Duration;

    let refused = |retryable| {
        QlError::new(ErrorCode::AppleClientInfoMismatch, "refused", retryable)
            .with_raw_code("-29004")
    };
    let offline = || QlError::new(ErrorCode::EnvAnisetteUnavailable, "offline", true);
    // Fails each attempt in turn. Returns the servers asked, with * for the saved identity.
    let run = |saved: bool, limit: u64, errors: Vec<QlError>| {
        let servers = ["a", "b", "c"].map(str::to_owned).to_vec();
        let mut search = ServerSearch::new(servers, saved, Duration::from_secs(limit));
        let mut asked = String::new();
        for error in errors {
            let Some((server, reuse)) = search.next() else {
                break;
            };
            asked.push_str(&server);
            if reuse {
                asked.push('*');
            }
            if let Err(error) = search.record(error) {
                return (asked, error);
            }
        }
        assert!(search.next().is_none(), "{asked}");
        (asked, search.into_error())
    };

    let unknown =
        || QlError::new(ErrorCode::EnvAnisetteUnavailable, "unknown", true).with_raw_code("-45061");

    let (asked, error) = run(false, 60, vec![refused(true), offline(), offline()]);
    assert_eq!(asked, "abc");
    assert_eq!(error.code, ErrorCode::AppleClientInfoMismatch);
    assert_eq!(error.raw_code.as_deref(), Some("-29004"));

    // A refused saved identity is replaced on the same server, which may be the only one.
    let (asked, _) = run(
        true,
        60,
        vec![offline(), refused(true), refused(true), offline()],
    );
    assert_eq!(asked, "a*b*bc");

    // Two refused new identities are enough for one sign-in.
    let (asked, error) = run(
        true,
        60,
        vec![refused(true), refused(true), refused(true), refused(true)],
    );
    assert_eq!(asked, "a*ab");
    assert!(error.message.contains("identities refused: 3"), "{error}");

    // The saved identity may belong to another server. A new one is the last resort, and a
    // server that did not answer is not asked again.
    let (asked, _) = run(
        true,
        60,
        vec![unknown(), offline(), unknown(), offline(), offline()],
    );
    assert_eq!(asked, "a*b*c*ac");

    // A fault of Apple's registration must not use up the identities of a whole day.
    let servers = (0..5).map(|n| n.to_string()).collect();
    let mut search = ServerSearch::new(servers, false, Duration::from_secs(60));
    while search.next().is_some() {
        search.registrations += 1;
        search.record(offline()).unwrap();
    }
    assert_eq!(search.registrations, 3);

    // After the password proof, or for any account or service error, nothing is sent again.
    for error in [
        refused(false),
        QlError::new(ErrorCode::AppleInvalidCredentials, "password", false),
        QlError::new(ErrorCode::AppleAccountLocked, "locked", false),
        QlError::new(ErrorCode::AppleGrandSlamUnavailable, "503", true),
    ] {
        let code = error.code;
        let (asked, error) = run(true, 60, vec![error]);
        assert_eq!((asked.as_str(), error.code), ("a*", code));
    }

    // The password was accepted, but the request for a code was not. Another attempt would be
    // another sign-in for Apple.
    let unverified =
        || QlError::new(ErrorCode::AppleEdgeRejected, "HTTP 401", false).with_raw_code("HTTP-401");
    for saved in [true, false] {
        let (asked, error) = run(saved, 60, vec![unverified(), offline()]);
        assert_eq!(asked, if saved { "a*" } else { "a" });
        assert_eq!(error.message, "HTTP 401");
    }

    let (asked, error) = run(false, 0, vec![offline(), offline()]);
    assert_eq!(asked, "a");
    assert_eq!(error.code, ErrorCode::EnvAnisetteUnavailable);
}

use proptest::prelude::*;

proptest! {
    #[test]
    fn applying_team_scope_is_idempotent(
        bundle in "[a-zA-Z][a-zA-Z0-9.]{0,80}",
        team in "[A-Z0-9]{1,10}",
        already_scoped in any::<bool>(),
    ) {
        let suffix = format!(".{team}");
        let extended = format!("{bundle}{suffix}");
        let raw = if already_scoped { &extended } else { &bundle };
        let scoped = team_scoped_bundle_id(raw, &team);
        prop_assert!(scoped.ends_with(&suffix));
        prop_assert!(scoped == *raw || scoped == extended);
        if raw.ends_with(&suffix) {
            prop_assert_eq!(&scoped, raw);
        }
        prop_assert_eq!(team_scoped_bundle_id(&scoped, &team), scoped);
    }

    #[test]
    fn refresh_window_matches_integer_timestamp_model(
        window in prop_oneof![Just(i64::MAX), Just(i64::MIN), -48i64..240],
        last_minutes in proptest::option::of(-1800i64..60),
        profile_hours in -12i64..144,
        cert_hours in proptest::option::of(-12i64..144),
    ) {
        let store = StateStore::open_in_memory().unwrap();
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let mut app = sample_app("model", 0, "active", true);
        app.profile_expires_at = now + Duration::hours(profile_hours);
        app.cert_expires_at = cert_hours.map(|hours| now + Duration::hours(hours));
        app.last_refreshed_at = last_minutes.map(|mins| now + Duration::minutes(mins));
        store.upsert_managed_app(&app).unwrap();

        let expected = last_minutes.is_none_or(|last| last <= -720)
            && profile_hours.min(cert_hours.unwrap_or(i64::MAX)) <= window.max(1);
        let actual = AutoRefreshScheduler::apps_due_for_refresh(&store, now, window).unwrap();
        prop_assert_eq!(!actual.is_empty(), expected);
    }

    #[test]
    fn persisted_refresh_retry_saturates(
        previous in prop_oneof![0u32..32, any::<u32>(), Just(u32::MAX)],
    ) {
        let store = StateStore::open_in_memory().unwrap();
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let key = retry_key("model");
        store.set_setting(&key, &RefreshRetry { failures: previous, retry_at: now }).unwrap();
        record_refresh_retry(&store, "model", now).unwrap();
        let retry = store.get_setting::<RefreshRetry>(&key).unwrap().unwrap();
        const MINUTES: [i64; 8] = [5, 10, 20, 40, 80, 160, 320, 640];
        prop_assert_eq!(retry.retry_at, now + Duration::minutes(MINUTES[previous.min(7) as usize]));
        prop_assert_eq!(retry.failures, previous.saturating_add(1));
    }
}

#[test]
fn team_scoping_is_idempotent() {
    let scoped = team_scoped_bundle_id("com.example.fixture", "TEAM123");
    assert_eq!(scoped, "com.example.fixture.TEAM123");
    assert_eq!(team_scoped_bundle_id(&scoped, "TEAM123"), scoped);
    assert_eq!(
        team_scoped_bundle_id("com.example.BTEAM123", "TEAM123"),
        "com.example.BTEAM123.TEAM123"
    );
}

#[test]
fn apple_id_provisioning_uses_the_ids_written_to_the_extensions() {
    let app = tempfile::tempdir().unwrap();
    let plugin = app.path().join("PlugIns/Widget.appex");
    std::fs::create_dir_all(&plugin).unwrap();
    for (directory, id) in [
        (app.path(), "com.example.fixture"),
        (plugin.as_path(), "com.example.fixture.Widget"),
    ] {
        std::fs::write(
            directory.join("Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"#
            ),
        )
        .unwrap();
    }
    let report = prepare_apple_id_bundle(app.path(), "TEAM123", false).unwrap();
    assert_eq!(report.bundle_id, "com.example.fixture.TEAM123");
    assert_eq!(report.plugins.len(), 1);
    assert_eq!(
        report.plugins[0].bundle_id,
        "com.example.fixture.TEAM123.Widget"
    );
    assert_eq!(
        prepare_apple_id_bundle(app.path(), "TEAM123", false).unwrap(),
        report
    );
}

#[test]
fn failed_refresh_observes_persisted_exponential_backoff() {
    let store = StateStore::open_in_memory().unwrap();
    let now = Utc::now();
    let mut app = sample_app("backoff", 1, "active", true);
    app.last_refreshed_at = None;
    store.upsert_managed_app(&app).unwrap();
    record_refresh_retry(&store, &app.id, now).unwrap();
    record_refresh_retry(&store, &app.id, now).unwrap();
    assert!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, now + Duration::minutes(9), 48)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        AutoRefreshScheduler::apps_due_for_refresh(&store, now + Duration::minutes(10), 48)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn signing_out_preserves_signing_keys_and_removing_an_account_erases_them() {
    let store = StateStore::open_in_memory().unwrap();
    let dir = std::env::temp_dir().join(format!("ql-account-removal-{}", Uuid::new_v4()));
    let _cleanup = TempGuard(vec![dir.clone()]);
    let vault = LocalVaultSecretStore::new(dir);
    let account = "first@example.invalid";
    let fixture = SecretString::new("test fixture".to_owned());
    let removed = [
        format!("pw:{account}"),
        format!("session:{account}"),
        format!("devkey:{account}:FIRSTTEAM"),
        format!("devkey:{account}:SECONDTEAM"),
        format!("imported-devkey:{account}:FIRSTTEAM:fingerprint"),
    ];
    let preserved = "session:next@example.invalid";
    for key in removed.iter().map(String::as_str).chain([preserved]) {
        vault.set_secret(KEYCHAIN_SERVICE, key, &fixture).unwrap();
    }
    remove_account_with_vault(&store, &vault, account, false).unwrap();
    for key in &removed[..2] {
        assert!(vault.get_secret(KEYCHAIN_SERVICE, key).unwrap().is_none());
    }
    for key in &removed[2..] {
        assert!(vault.get_secret(KEYCHAIN_SERVICE, key).unwrap().is_some());
    }
    remove_account_with_vault(&store, &vault, account, true).unwrap();
    for key in &removed {
        assert!(vault.get_secret(KEYCHAIN_SERVICE, key).unwrap().is_none());
    }
    assert!(
        vault
            .get_secret(KEYCHAIN_SERVICE, preserved)
            .unwrap()
            .is_some()
    );
}

pub(super) fn sample_app(
    id: &str,
    expires_in_hours: i64,
    status: &str,
    auto: bool,
) -> ManagedAppRecord {
    let now = Utc::now();
    ManagedAppRecord {
        id: id.to_owned(),
        device_udid: "00008130-001234567890001E".to_owned(),
        apple_id: "user@example.invalid".to_owned(),
        team_id: "TEAM123".to_owned(),
        original_bundle_id: format!("com.example.{id}"),
        signed_bundle_id: format!("com.example.{id}.team"),
        app_name: "Demo".to_owned(),
        ipa_storage_path: "/tmp/demo.ipa".to_owned(),
        recipe_json: "{}".to_owned(),
        signing_mode: "apple_id_sideload".to_owned(),
        cert_expires_at: Some(now + Duration::days(300)),
        profile_expires_at: now + Duration::hours(expires_in_hours),
        auto_refresh: auto,
        last_refreshed_at: None,
        last_error: None,
        status: status.to_owned(),
    }
}

#[test]
fn managed_app_commit_keeps_the_previous_row_and_file_when_the_write_fails() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("state.db");
    let store = StateStore::open(&db_path).unwrap();
    let old_path = dir.path().join("old.ipa");
    std::fs::write(&old_path, b"old ipa").unwrap();
    let mut old = sample_app("same-id", 24, "active", true);
    old.ipa_storage_path = old_path.display().to_string();
    store.upsert_managed_app(&old).unwrap();

    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER deny_update BEFORE UPDATE ON managed_apps
             BEGIN SELECT RAISE(ABORT, 'synthetic update failure'); END;",
    )
    .unwrap();

    let new_path = dir.path().join("new.ipa");
    std::fs::write(&new_path, b"new ipa").unwrap();
    let mut new = sample_app("same-id", 48, "active", true);
    new.ipa_storage_path = new_path.display().to_string();
    new.recipe_json = r#"{"custom_bundle_id":"fixture"}"#.to_owned();
    assert!(matches!(
        finish_install(&store, Some(new.clone()), None, None, None),
        SideloadOutcome::InstalledWithoutRefresh(_)
    ));
    assert_eq!(store.managed_app("same-id").unwrap().unwrap(), old);
    assert!(old_path.exists());

    db.execute_batch("DROP TRIGGER deny_update").unwrap();
    assert_eq!(
        finish_install(&store, Some(new.clone()), None, None, None),
        SideloadOutcome::Installed
    );
    assert_eq!(store.managed_app("same-id").unwrap().unwrap(), new);
    assert!(new_path.exists());
}

#[test]
fn scheduler_selects_only_due_active_apps_within_48h_window() {
    let store = StateStore::open_in_memory().unwrap();
    store
        .upsert_managed_app(&sample_app("due", 24, "active", true))
        .unwrap();
    store
        .upsert_managed_app(&sample_app("fresh", 120, "active", true))
        .unwrap();
    store
        .upsert_managed_app(&sample_app("paused_2fa", 12, "needs_reauth", true))
        .unwrap();
    store
        .upsert_managed_app(&sample_app("disabled", 12, "active", false))
        .unwrap();

    let due = AutoRefreshScheduler::apps_due_for_refresh(&store, Utc::now(), 48).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, "due");
}

#[test]
fn scheduler_excludes_local_mac_udid() {
    let Some(mac_udid) = local_mac::local_mac_udid() else {
        return;
    };
    let store = StateStore::open_in_memory().unwrap();
    let mut mac_app = sample_app("mac_app", 1, "active", true);
    mac_app.device_udid = mac_udid.to_ascii_lowercase();
    store.upsert_managed_app(&mac_app).unwrap();

    let due = AutoRefreshScheduler::apps_due_for_refresh(&store, Utc::now(), 48).unwrap();
    assert!(due.is_empty());
}

#[test]
fn partition_bundle_files_separates_static_assets_from_signing_files() {
    let dir = std::env::temp_dir().join(format!("ql-part-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("_CodeSignature")).unwrap();
    std::fs::create_dir_all(dir.join("Frameworks")).unwrap();
    std::fs::create_dir_all(dir.join("Custom/Sub.framework")).unwrap();
    std::fs::create_dir_all(dir.join("Extensions/Widget.appex")).unwrap();
    std::fs::create_dir_all(dir.join("en.lproj")).unwrap();

    std::fs::write(dir.join("Assets.car"), b"asset-bytes").unwrap();
    std::fs::write(dir.join("en.lproj/Localizable.strings"), b"strings").unwrap();
    std::fs::write(dir.join("en.lproj/InfoPlist.strings"), b"names").unwrap();
    std::fs::write(dir.join("Info.plist"), b"<plist/>").unwrap();
    std::fs::write(dir.join("embedded.mobileprovision"), b"prov").unwrap();
    std::fs::write(dir.join("_CodeSignature/CodeResources"), b"sig").unwrap();
    std::fs::write(dir.join("Frameworks/helper.dylib"), b"dylib").unwrap();
    std::fs::write(dir.join("Custom/Sub.framework/Info.plist"), b"<plist/>").unwrap();
    std::fs::write(dir.join("Extensions/Widget.appex/Info.plist"), b"<plist/>").unwrap();
    let mut macho = vec![0u8; 32];
    macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
    std::fs::write(dir.join("DemoApp"), &macho).unwrap();

    let (static_files, mutable_files) = partition_bundle_files(&dir).unwrap();
    let static_set: HashSet<String> = static_files
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    let mutable_set: HashSet<String> = mutable_files
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();

    assert!(static_set.contains("Assets.car"));
    assert!(static_set.contains("en.lproj/Localizable.strings"));
    assert_eq!(static_set.len(), 2);

    assert!(mutable_set.contains("Info.plist"));
    assert!(mutable_set.contains("en.lproj/InfoPlist.strings"));
    assert!(mutable_set.contains("embedded.mobileprovision"));
    assert!(mutable_set.contains("_CodeSignature/CodeResources"));
    assert!(mutable_set.contains("Frameworks/helper.dylib"));
    assert!(mutable_set.contains("Custom/Sub.framework/Info.plist"));
    assert!(mutable_set.contains("Extensions/Widget.appex/Info.plist"));
    assert!(mutable_set.contains("DemoApp"));

    let _ = std::fs::remove_dir_all(&dir);
}

struct MockStreamingDeviceService {
    cancelled_observed: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl DeviceService for MockStreamingDeviceService {
    async fn list_devices(&self) -> Result<Vec<ql_device::DeviceSummary>, QlError> {
        Ok(vec![])
    }

    async fn install_signed_ipa(
        &self,
        _udid: &str,
        _ipa_path: &Path,
        _chunk_mb: usize,
        _progress: ql_device::ProgressCallback,
        _cancel: CancellationToken,
    ) -> Result<(), QlError> {
        Ok(())
    }

    async fn list_installed_apps(
        &self,
        _udid: &str,
    ) -> Result<Vec<ql_device::InstalledAppInfo>, QlError> {
        Ok(vec![])
    }

    async fn export_pairing_file(&self, _udid: &str) -> Result<Vec<u8>, QlError> {
        Ok(vec![])
    }

    async fn inject_pairing_file(
        &self,
        _udid: &str,
        _bundle_id: &str,
        _remote_path: &str,
        _data: &[u8],
    ) -> Result<(), QlError> {
        Ok(())
    }

    fn supports_streaming_ipa(&self) -> bool {
        true
    }

    async fn install_streaming_ipa(
        &self,
        _udid: &str,
        _remote_file_name: &str,
        _estimated_total_bytes: u64,
        mut chunks_rx: tokio::sync::mpsc::Receiver<UploadChunk>,
        _progress: ql_device::ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.cancelled_observed.store(true, Ordering::SeqCst);
                    return Err(QlError::new(ErrorCode::JobCancelled, "cancelled", false));
                }
                msg = chunks_rx.recv() => {
                    if msg.is_none() {
                        return Err(QlError::new(ErrorCode::JobCancelled, "closed", false));
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn dynamic_upload_aborts_stream_immediately_when_auth_fails() {
    let base = std::env::temp_dir().join(format!("ql-dyn-abort-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let src = base.join("src");
    let app = src.join("Payload/Demo.app");
    std::fs::create_dir_all(&app).unwrap();
    let plist_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.example.demo</string>
  <key>CFBundleDisplayName</key><string>Demo</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleExecutable</key><string>Demo</string>
</dict></plist>"#;
    std::fs::write(app.join("Info.plist"), plist_xml).unwrap();
    std::fs::write(app.join("Assets.car"), vec![0x42u8; 64 * 1024]).unwrap();
    // Minimal arm64 Mach-O header
    let mut macho = vec![0u8; 64];
    macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
    macho[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
    std::fs::write(app.join("Demo"), &macho).unwrap();

    let ipa = base.join("demo.ipa");
    pack_ipa(&src, &ipa).unwrap();

    let store = StateStore::open_in_memory().unwrap();
    let cancelled_observed = Arc::new(AtomicBool::new(false));
    let svc = MockStreamingDeviceService {
        cancelled_observed: Arc::clone(&cancelled_observed),
    };
    let req = JobRequest {
        ipa_path: ipa,
        target_udid: Some("00008130-001234567890001E".to_owned()),
        install_on_local_mac: false,
        signing_mode: SigningMode::AppleIdSideload,
        export_path: None,
        export_signed: false,
        apple_id: None, // triggers immediate AppleSessionExpired
        team_id: None,
        refresh: None,
        plugin_profiles: Default::default(),
        expected_source_id: None,
        p12_path: None,
        p12_password: None,
        reuse_development_p12: false,
        mobileprovision_path: None,
        custom_entitlements_path: None,
        recipe: PatchRecipe::default(),
        auto_refresh: false,
        ignore_preflight_errors: true,
        dynamic_upload: true,
        upload_chunk_mb: 1,
    };
    let cb: StageCallback = Arc::new(|_| {});
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run_dynamic_apple_id_install(
            &SigningJob {
                req: &req,
                app_dir: &app,
                report: &analyze_app_bundle(&app, true).unwrap(),
                entitlements: None,
                store: &store,
                on_progress: &cb,
                cancel: &CancellationToken::new(),
            },
            "fixture-device",
            &svc,
            &mut InstallJournal::default(),
        ),
    )
    .await
    .expect("dynamic upload must not hang when auth fails")
    .unwrap_err();

    assert_eq!(err.code, ErrorCode::AppleSessionExpired);
    assert!(cancelled_observed.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn job_request_redacts_and_skips_serializing_p12_password() {
    let req: JobRequest = serde_json::from_value(serde_json::json!({
        "ipa_path": "/tmp/app.ipa",
        "target_udid": "device-1",
        "install_on_local_mac": false,
        "signing_mode": "pkcs12",
        "export_path": null,
        "export_signed": false,
        "apple_id": null,
        "p12_path": "/tmp/cert.p12",
        "p12_password": "top-secret-p12-pass",
        "mobileprovision_path": "/tmp/profile.mobileprovision",
        "custom_entitlements_path": null,
        "recipe": PatchRecipe::default(),
        "auto_refresh": false,
        "ignore_preflight_errors": false,
        "upload_chunk_mb": 2
    }))
    .unwrap();
    assert_eq!(
        req.p12_password.as_ref().map(SecretString::expose),
        Some("top-secret-p12-pass")
    );
    let dbg = format!("{req:?}");
    assert!(!dbg.contains("top-secret-p12-pass"));
    let encoded = serde_json::to_string(&req).unwrap();
    assert!(!encoded.contains("top-secret-p12-pass"));
    assert!(!encoded.contains("p12_password"));
}

#[test]
fn requested_groups_reach_only_extensions_that_used_app_groups() {
    let requested = vec!["group.com.example.shared".to_owned()];
    let plugin = |groups: &[&str]| ql_ipa::PluginInfo {
        name: "Widget.appex".to_owned(),
        bundle_id: "com.example.app.widget".to_owned(),
        relative_path: "PlugIns/Widget.appex".to_owned(),
        has_embedded_profile: false,
        app_groups: groups.iter().map(|g| (*g).to_owned()).collect(),
    };
    assert_eq!(
        signing::extension_groups(&requested, &plugin(&["group.original"])),
        requested.as_slice()
    );
    assert!(signing::extension_groups(&requested, &plugin(&[])).is_empty());
    assert!(signing::extension_groups(&[], &plugin(&["group.original"])).is_empty());
}

#[test]
fn signing_in_again_keeps_a_recent_free_team_app_id_count() {
    let now = Utc::now();
    let account = |team: &str, remaining: Option<i64>, days: i64| AccountRecord {
        apple_id: "user@example.com".to_owned(),
        team_id: Some(team.to_owned()),
        team_name: None,
        is_paid: false,
        anisette_origin: "mac".to_owned(),
        cached_app_ids_remaining: remaining,
        cached_at: Some(now - chrono::Duration::days(days)),
    };
    let recent = account("TEAM", Some(2), 1);
    assert_eq!(
        crate::authentication::sign_in_app_id_quota(Some(&recent), Some("TEAM"), false, now),
        (Some(2), recent.cached_at)
    );
    for (previous, team) in [
        (None, Some("TEAM")),
        (Some(account("TEAM", Some(2), 8)), Some("TEAM")),
        (Some(account("OTHER", Some(2), 1)), Some("TEAM")),
        (Some(account("TEAM", None, 1)), Some("TEAM")),
    ] {
        assert_eq!(
            crate::authentication::sign_in_app_id_quota(previous.as_ref(), team, false, now),
            (Some(10), Some(now))
        );
    }
    assert_eq!(
        crate::authentication::sign_in_app_id_quota(Some(&recent), Some("TEAM"), true, now).0,
        None
    );
}

#[test]
fn refresh_failures_pause_for_sign_in_when_the_saved_session_is_gone() {
    use crate::refresh::refresh_failure_status;
    let error = |code, retryable| QlError::new(code, "fixture", retryable);
    for code in [ErrorCode::AppleSessionExpired, ErrorCode::VaultUnreadable] {
        assert_eq!(refresh_failure_status(&error(code, false)), "needs_reauth");
    }
    assert_eq!(
        refresh_failure_status(&error(ErrorCode::SigningProfileInvalid, true)),
        "fatal_error"
    );
    assert_eq!(
        refresh_failure_status(&error(ErrorCode::DeviceLocked, true)),
        "active"
    );
}

#[test]
fn refresh_failures_the_user_can_fix_elsewhere_keep_the_schedule() {
    use crate::refresh::refresh_failure_status;
    for code in [
        ErrorCode::DeviceUntrusted,
        ErrorCode::DeviceDeveloperModeDisabled,
        ErrorCode::DeviceInsufficientStorage,
        ErrorCode::AppleActiveAppLimitReached,
        ErrorCode::AppleAppIdLimitReached,
        ErrorCode::RemoteAnisetteConsentRequired,
        ErrorCode::EnvAnisetteUnavailable,
    ] {
        let error = QlError::new(code, "fixture", false);
        assert_eq!(refresh_failure_status(&error), "active", "{code:?}");
    }
    for code in [
        ErrorCode::DeviceInstallProhibited,
        ErrorCode::AppleGrandSlamUnavailable,
        ErrorCode::Internal,
    ] {
        let error = QlError::new(code, "fixture", false);
        assert_eq!(refresh_failure_status(&error), "fatal_error", "{code:?}");
    }
}

#[test]
fn turning_auto_refresh_on_resumes_a_stopped_app() {
    let store = StateStore::open_in_memory().unwrap();
    let app = sample_app("stopped", 1, "active", true);
    store.upsert_managed_app(&app).unwrap();
    let (_, revision) = store.managed_app_version(&app.id).unwrap().unwrap();
    record_refresh_retry(&store, &app.id, Utc::now()).unwrap();
    assert!(
        store
            .set_refresh_failure(&app.id, &revision, "fatal_error", "fixture")
            .unwrap()
    );
    let due = || AutoRefreshScheduler::apps_due_for_refresh(&store, Utc::now(), 48).unwrap();
    assert!(due().is_empty());

    store.set_managed_app_auto_refresh(&app.id, false).unwrap();
    let paused = store.managed_app(&app.id).unwrap().unwrap();
    assert_eq!(paused.status, "fatal_error");
    assert_eq!(paused.last_error.as_deref(), Some("fixture"));

    store.set_managed_app_auto_refresh(&app.id, true).unwrap();
    assert_eq!(due(), std::slice::from_ref(&app));
    assert!(
        store
            .get_setting::<RefreshRetry>(&retry_key(&app.id))
            .unwrap()
            .is_none()
    );
}

#[test]
fn turning_auto_refresh_on_does_not_replace_a_required_sign_in() {
    let store = StateStore::open_in_memory().unwrap();
    let app = sample_app("signed-out", 1, "needs_reauth", false);
    store.upsert_managed_app(&app).unwrap();
    store.set_managed_app_auto_refresh(&app.id, true).unwrap();
    let saved = store.managed_app(&app.id).unwrap().unwrap();
    assert_eq!(saved.status, "needs_reauth");
}

#[test]
fn installed_refresh_survives_a_switch_flipped_during_installation() {
    let refreshed = |app: &ManagedAppRecord| ManagedAppRecord {
        profile_expires_at: app.profile_expires_at + Duration::days(7),
        last_refreshed_at: Some(Utc::now()),
        ..app.clone()
    };
    let identity = |app: &ManagedAppRecord, revision: String| RefreshIdentity {
        app: app.clone(),
        revision,
        extensions: None,
        cached_inputs: false,
        imported_key: None,
    };

    for global in [false, true] {
        let store = StateStore::open_in_memory().unwrap();
        store
            .upsert_managed_app(&sample_app("app", 1, "active", true))
            .unwrap();
        let (app, revision) = store.managed_app_version("app").unwrap().unwrap();
        let new = refreshed(&app);
        if global {
            store
                .save_app_settings(&serde_json::json!({"auto_refresh_enabled": false}), false)
                .unwrap();
        } else {
            store.set_managed_app_auto_refresh("app", false).unwrap();
        }
        let refresh = identity(&app, revision);
        assert!(refresh.check_current(&store).is_err());
        assert_eq!(
            finish_install(&store, Some(new.clone()), None, Some(&refresh), None),
            SideloadOutcome::Installed
        );
        let saved = store.managed_app("app").unwrap().unwrap();
        assert_eq!(saved.status, "active");
        assert_eq!(saved.profile_expires_at, new.profile_expires_at);
        // The user's latest choice stays.
        assert_eq!(saved.auto_refresh, global);
        store.set_managed_app_auto_refresh("app", true).unwrap();
    }

    // Another source for the same app still wins over the running refresh.
    let store = StateStore::open_in_memory().unwrap();
    store
        .upsert_managed_app(&sample_app("app", 1, "active", true))
        .unwrap();
    let (app, revision) = store.managed_app_version("app").unwrap().unwrap();
    let replacement = ManagedAppRecord {
        ipa_storage_path: "/tmp/other.ipa".to_owned(),
        ..app.clone()
    };
    store.upsert_managed_app(&replacement).unwrap();
    assert!(matches!(
        finish_install(
            &store,
            Some(refreshed(&app)),
            None,
            Some(&identity(&app, revision)),
            None
        ),
        SideloadOutcome::InstalledWithoutRefresh(_)
    ));
    let saved = store.managed_app("app").unwrap().unwrap();
    assert_eq!(saved.ipa_storage_path, replacement.ipa_storage_path);
}

#[test]
#[ignore = "manual scheduler benchmark"]
fn benchmark_refresh_scan() {
    for (total, enabled) in [(10, 10), (100, 10), (1000, 10), (100, 100)] {
        let store = StateStore::open_in_memory().unwrap();
        let now = Utc::now();
        for i in 0..total {
            let app = sample_app(&format!("app{i}"), 1, "active", i < enabled);
            store.upsert_managed_app(&app).unwrap();
        }
        let scan = || {
            let due = AutoRefreshScheduler::apps_due_for_refresh(&store, now, 48).unwrap();
            assert_eq!(due.len(), enabled);
        };
        scan();
        let mut samples = [0; 31];
        for sample in &mut samples {
            let start = std::time::Instant::now();
            for _ in 0..10 {
                scan();
            }
            *sample = start.elapsed().as_nanos() / 10;
        }
        samples.sort_unstable();
        println!("total={total} enabled={enabled} median_ns={}", samples[15]);
    }
}

#[test]
fn corrupt_retry_only_blocks_its_own_app() {
    let store = StateStore::open_in_memory().unwrap();
    for id in ["broken", "healthy"] {
        store
            .upsert_managed_app(&sample_app(id, 1, "active", true))
            .unwrap();
    }
    store.set_setting(&retry_key("broken"), &"invalid").unwrap();
    let due = AutoRefreshScheduler::apps_due_for_refresh(&store, Utc::now(), 48).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, "healthy");
    assert_eq!(
        store
            .get_setting::<String>(&retry_key("broken"))
            .unwrap()
            .unwrap(),
        "invalid"
    );
}
