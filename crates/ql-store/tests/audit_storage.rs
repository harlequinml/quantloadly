#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Barrier};

use chrono::{DateTime, TimeDelta, Utc};
use ql_store::{LocalVaultSecretStore, ManagedAppRecord, SecretStore, StateStore};
use ql_types::SecretString;
use rusqlite::Connection;

fn app(id: &str, now: DateTime<Utc>) -> ManagedAppRecord {
    ManagedAppRecord {
        id: id.to_owned(),
        device_udid: "fixture-device".to_owned(),
        apple_id: "fixture@example.invalid".to_owned(),
        team_id: "FIXTURE".to_owned(),
        original_bundle_id: "com.example.audit".to_owned(),
        signed_bundle_id: "com.example.audit.FIXTURE".to_owned(),
        app_name: "Fixture".to_owned(),
        ipa_storage_path: "fixture.ipa".to_owned(),
        recipe_json: "{}".to_owned(),
        signing_mode: "apple_id_sideload".to_owned(),
        cert_expires_at: Some(now + TimeDelta::days(7)),
        profile_expires_at: now + TimeDelta::days(5),
        auto_refresh: true,
        last_refreshed_at: Some(now),
        last_error: None,
        status: "active".to_owned(),
    }
}

fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().permissions().mode() & 0o777
}

#[test]
fn upsert_rolls_back_the_removed_row_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let old = app("fixture-old-row", Utc::now());
    let mut new = app(
        "fixture-new-row",
        old.last_refreshed_at.unwrap() + TimeDelta::days(1),
    );
    new.ipa_storage_path = "fixture-update.ipa".to_owned();
    let store = StateStore::open(&path).unwrap();
    store.upsert_managed_app(&old).unwrap();
    let injector = Connection::open(&path).unwrap();
    injector
        .execute_batch(
            "CREATE TRIGGER deny_update BEFORE INSERT ON managed_apps
             WHEN NEW.id = 'fixture-new-row'
             BEGIN SELECT RAISE(ABORT, 'synthetic insertion failure'); END;",
        )
        .unwrap();
    let failure = store.upsert_managed_app(&new).unwrap_err();
    assert!(failure.message.contains("synthetic insertion failure"));
    let observer = StateStore::open(&path).unwrap();
    assert_eq!(
        observer.list_managed_apps().unwrap(),
        std::slice::from_ref(&old)
    );
    injector.execute_batch("DROP TRIGGER deny_update").unwrap();
    store.upsert_managed_app(&new).unwrap();
    assert!(new.profile_expires_at > old.profile_expires_at);
    assert!(new.last_refreshed_at > old.last_refreshed_at);
    assert_eq!(new.signed_bundle_id, old.signed_bundle_id);
    assert_eq!(observer.list_managed_apps().unwrap(), [new]);
}

#[test]
fn upgrades_unversioned_settings_with_concurrent_connections() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let legacy = Connection::open(&path).unwrap();
    legacy
        .execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);
             INSERT INTO settings VALUES ('fixture_preference', '73');
             PRAGMA user_version = 0;",
        )
        .unwrap();
    drop(legacy);
    let start = Arc::new(Barrier::new(2));
    std::thread::scope(|scope| {
        for key in ["first", "second"] {
            let start = Arc::clone(&start);
            let path = &path;
            scope.spawn(move || {
                start.wait();
                let store = StateStore::open(path).unwrap();
                assert_eq!(
                    store.get_setting::<u64>("fixture_preference").unwrap(),
                    Some(73)
                );
                store.set_setting(key, &true).unwrap();
            });
        }
    });
    let store = StateStore::open(&path).unwrap();
    assert_eq!(store.get_setting::<bool>("first").unwrap(), Some(true));
    assert_eq!(store.get_setting::<bool>("second").unwrap(), Some(true));
    let db = Connection::open(&path).unwrap();
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2);
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn refresh_lock_clears_after_filesystem_failure_and_blocks_other_connections() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let first = StateStore::open(&path).unwrap();
    let second = StateStore::open(&path).unwrap();
    let lock_path = path.with_extension("refresh.lock");
    std::fs::create_dir(&lock_path).unwrap();
    assert!(first.try_refresh_guard().is_err());
    std::fs::remove_dir(&lock_path).unwrap();
    let guard = first.try_refresh_guard().unwrap().unwrap();
    assert!(first.try_refresh_guard().unwrap().is_none());
    assert!(second.try_refresh_guard().unwrap().is_none());
    assert_eq!(mode(&lock_path), 0o600);
    drop(guard);
    assert!(second.try_refresh_guard().unwrap().is_some());
}

#[test]
fn vault_denies_nonprivate_input_without_discarding_existing_entries() {
    let directory = tempfile::tempdir().unwrap();
    let vault = LocalVaultSecretStore::new(directory.path().to_owned());
    let fixture = SecretString::new("synthetic fixture".to_owned());
    vault.set_secret("fixture", "old", &fixture).unwrap();
    let path = directory.path().join("vault.enc");
    let original = std::fs::read(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert!(vault.get_secret("fixture", "old").is_err());
    assert!(vault.set_secret("fixture", "new", &fixture).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    vault.set_secret("fixture", "new", &fixture).unwrap();
    assert!(vault.get_secret("fixture", "old").unwrap().is_some());
    assert!(vault.get_secret("fixture", "new").unwrap().is_some());
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(directory.path()), 0o700);
}
