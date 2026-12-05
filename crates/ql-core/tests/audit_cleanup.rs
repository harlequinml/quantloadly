#![allow(clippy::unwrap_used, unsafe_code)]

use std::path::Path;

use chrono::{TimeDelta, Utc};
use ql_core::remove_managed_app;
use ql_store::{ManagedAppRecord, StateStore};

fn app(id: &str, device: &str, ipa: &Path, bundle_id: &str) -> ManagedAppRecord {
    let now = Utc::now();
    ManagedAppRecord {
        id: id.to_owned(),
        device_udid: device.to_owned(),
        apple_id: "fixture@example.invalid".to_owned(),
        team_id: "FIXTURE".to_owned(),
        original_bundle_id: bundle_id.to_owned(),
        signed_bundle_id: format!("{bundle_id}.FIXTURE"),
        app_name: "Fixture".to_owned(),
        ipa_storage_path: ipa.display().to_string(),
        recipe_json: "{}".to_owned(),
        signing_mode: "apple_id_sideload".to_owned(),
        cert_expires_at: Some(now + TimeDelta::days(7)),
        profile_expires_at: now + TimeDelta::days(5),
        auto_refresh: true,
        last_refreshed_at: None,
        last_error: None,
        status: "active".to_owned(),
    }
}

#[test]
fn removing_managed_app_rows_releases_only_owned_cache_and_last_references() {
    let fixture = tempfile::tempdir().unwrap();
    // This test binary contains a single test, so the process-global HOME change
    // cannot race another test in this process.
    unsafe {
        std::env::set_var("HOME", fixture.path());
    }
    let support = fixture
        .path()
        .join("Library/Application Support/Quantloadly");
    let ipas = support.join("ipas");
    let icons = support.join("icons");
    std::fs::create_dir_all(&ipas).unwrap();
    std::fs::create_dir_all(&icons).unwrap();

    let store = StateStore::open(&fixture.path().join("state.db")).unwrap();
    let shared_cache = ipas.join("shared-fixture.ipa");
    let other_cache = ipas.join("other-fixture.ipa");
    std::fs::write(&shared_cache, b"cached ipa").unwrap();
    std::fs::write(&other_cache, b"other cached ipa").unwrap();
    let icon = icons.join("com.example.fixture.png");
    std::fs::write(&icon, b"icon").unwrap();
    let arbitrary = fixture.path().join("user-chosen.ipa");
    std::fs::write(&arbitrary, b"source ipa").unwrap();

    store
        .upsert_managed_app(&app(
            "first",
            "device-a",
            &shared_cache,
            "com.example.fixture",
        ))
        .unwrap();
    store
        .upsert_managed_app(&app(
            "second",
            "device-a",
            &shared_cache,
            "com.example.second",
        ))
        .unwrap();
    store
        .upsert_managed_app(&app(
            "third",
            "device-b",
            &other_cache,
            "com.example.fixture",
        ))
        .unwrap();
    store
        .upsert_managed_app(&app(
            "external",
            "device-c",
            &arbitrary,
            "com.example.external",
        ))
        .unwrap();
    store
        .set_setting("refresh_retry:first", &"fixture")
        .unwrap();

    remove_managed_app(&store, "first").unwrap();
    assert!(store.managed_app("first").unwrap().is_none());
    assert!(
        shared_cache.exists(),
        "second row still references the cache"
    );
    assert!(icon.exists(), "third row still references the icon");
    assert!(
        store
            .get_setting::<String>("refresh_retry:first")
            .unwrap()
            .is_none()
    );

    remove_managed_app(&store, "second").unwrap();
    assert!(!shared_cache.exists());
    assert!(icon.exists());

    remove_managed_app(&store, "third").unwrap();
    assert!(!other_cache.exists());
    assert!(!icon.exists());

    remove_managed_app(&store, "external").unwrap();
    assert!(arbitrary.exists(), "user-owned source IPA must survive");

    // Repeating a completed removal is safe.
    remove_managed_app(&store, "second").unwrap();
    remove_managed_app(&store, "missing").unwrap();
    assert!(arbitrary.exists());

    let lock = store.reserve_install("fixture-target").unwrap();
    let other = StateStore::open(&fixture.path().join("state.db")).unwrap();
    assert!(other.reserve_install("FIXTURE-TARGET").is_err());
    assert!(other.reserve_install("different-target").is_ok());
    drop(lock);
    assert!(other.reserve_install("fixture-target").is_ok());

    let row = app("in-progress", "device-x", &arbitrary, "com.example.test");
    store.upsert_managed_app(&row).unwrap();
    let (_, old_revision) = store.managed_app_version(&row.id).unwrap().unwrap();
    other.set_managed_app_auto_refresh(&row.id, false).unwrap();
    other.set_managed_app_auto_refresh(&row.id, true).unwrap();
    assert!(
        store
            .publish_managed_app(&row, Some(&old_revision))
            .is_err()
    );
    let (_, revision_before_toggle) = store.managed_app_version(&row.id).unwrap().unwrap();
    other
        .save_app_settings(&serde_json::json!({"auto_refresh_enabled": false}), false)
        .unwrap();
    assert!(
        store
            .check_refresh_revision(&row.id, &revision_before_toggle)
            .is_err()
    );
    let (_, revision) = store.managed_app_version(&row.id).unwrap().unwrap();
    remove_managed_app(&other, &row.id).unwrap();
    assert!(store.publish_managed_app(&row, Some(&revision)).is_err());
    assert!(store.managed_app(&row.id).unwrap().is_none());
    assert!(arbitrary.exists());
}
