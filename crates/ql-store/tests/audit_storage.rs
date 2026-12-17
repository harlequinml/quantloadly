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
    assert_eq!(version, 3);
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

#[test]
fn v2_migrates_pending_identity_and_retry_without_changing_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY,value_json TEXT NOT NULL);
        INSERT INTO settings VALUES ('refresh_retry:x','7'),('app_settings','true'),('install:other:bad','{');
        PRAGMA user_version=2;").unwrap();
    let mut identity = ql_store::from_managed(&app("x", Utc::now()));
    identity.pending = true;
    db.execute(
        "INSERT INTO settings VALUES ('install:fixture-device:com.example.audit.fixture',?1)",
        [serde_json::to_string(&identity).unwrap()],
    )
    .unwrap();
    drop(db);
    for _ in 0..2 {
        let store = StateStore::open(&path).unwrap();
        assert_eq!(
            store
                .matching_installations("FIXTURE-device", "COM.example.audit")
                .unwrap(),
            vec![identity.clone()]
        );
        assert!(store.matching_installations("other", "unknown").is_err());
        assert_eq!(store.installations().unwrap(), vec![identity.clone()]);
        assert_eq!(
            store.get_setting::<u32>("refresh_retry:x").unwrap(),
            Some(7)
        );
        assert_eq!(
            store.get_setting::<bool>("app_settings").unwrap(),
            Some(true)
        );
    }
    let db = Connection::open(path).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM settings", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn profile_versions_advance_atomically() {
    let store = StateStore::open_in_memory().unwrap();
    assert!(store.save_profile_if_newer(3, &[1, 2, 3]).unwrap());
    assert!(!store.save_profile_if_newer(3, &[9]).unwrap());
    assert!(!store.save_profile_if_newer(2, &[9]).unwrap());
    assert_eq!(
        store
            .get_setting::<(u64, Vec<u8>)>("protocol_profile")
            .unwrap(),
        Some((3, vec![1, 2, 3]))
    );
    assert!(store.clear_stored_profile().unwrap());
    assert!(!store.clear_stored_profile().unwrap());
    assert!(store.save_profile_if_newer(1, &[4]).unwrap());
}

#[test]
fn a_damaged_profile_record_does_not_block_a_new_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    for damaged in ["{broken", "[\"x\",[1]]", "{}"] {
        drop(StateStore::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO settings(key,value_json) VALUES ('protocol_profile',?1)
                 ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json",
                [damaged],
            )
            .unwrap();
        let store = StateStore::open(&path).unwrap();
        assert!(store.save_profile_if_newer(2, &[5]).unwrap(), "{damaged}");
        assert_eq!(
            store
                .get_setting::<(u64, Vec<u8>)>("protocol_profile")
                .unwrap(),
            Some((2, vec![5]))
        );
    }
}

fn release_v2_database(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    db.execute_batch(include_str!("fixtures/schema_v2_1.0.1.sql"))
        .unwrap();
    db
}

fn backups(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("state.db.schema2-") && name.ends_with(".bak"))
        })
        .collect();
    found.sort();
    found
}

fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn release_v2_database_keeps_every_record_and_a_verified_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let writer = release_v2_database(&path);
    let now = Utc::now();
    let mut paused = app("fixture-paused", now);
    paused.device_udid = "second-device".to_owned();
    paused.auto_refresh = false;
    paused.status = "needs_reauth".to_owned();
    paused.last_error = Some("Sign in again".to_owned());
    paused.recipe_json =
        r#"{"extension_ids":{"PlugIns/Share.appex":"com.example.audit.FIXTURE.share"}}"#.to_owned();
    for (record, revision) in [
        (app("fixture-active", now), "rev-active"),
        (paused, "rev-paused"),
    ] {
        writer
            .execute(
                "INSERT INTO managed_apps (id, device_udid, apple_id, team_id, original_bundle_id,
                 signed_bundle_id, app_name, ipa_storage_path, recipe_json, signing_mode,
                 cert_expires_at, profile_expires_at, auto_refresh, last_refreshed_at, last_error,
                 status, revision) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                rusqlite::params![
                    record.id, record.device_udid, record.apple_id, record.team_id,
                    record.original_bundle_id, record.signed_bundle_id, record.app_name,
                    record.ipa_storage_path, record.recipe_json, record.signing_mode,
                    record.cert_expires_at.map(|d| d.to_rfc3339()),
                    record.profile_expires_at.to_rfc3339(), record.auto_refresh,
                    record.last_refreshed_at.map(|d| d.to_rfc3339()), record.last_error,
                    record.status, revision
                ],
            )
            .unwrap();
    }
    let mut identity = ql_store::from_managed(&app("fixture-active", now));
    identity.pending = true;
    writer
        .execute_batch(
            "INSERT INTO accounts VALUES ('fixture@example.invalid','FIXTURE','Fixture Team',0,'remote',7,'2026-12-01T00:00:00Z');
             INSERT INTO settings VALUES ('app_settings','{\"privacy_mode\":true,\"refresh_window_hours\":36}');
             INSERT INTO settings VALUES ('refresh_retry:fixture-active','{\"attempt\":2}');
             INSERT INTO settings VALUES ('protocol_profile','[4,[1,2,3]]');
             INSERT INTO refresh_history (app_id, ts, outcome, message) VALUES
                ('fixture-active','2026-12-01T00:00:00Z','refreshed','ok'),
                ('fixture-paused','2026-12-02T00:00:00Z','failed','offline');
             INSERT INTO job_status VALUES ('job-1', unixepoch(), '{\"stage\":\"completed\"}');",
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO settings VALUES ('install:fixture-device:com.example.audit.fixture', ?1)",
            [serde_json::to_string(&identity).unwrap()],
        )
        .unwrap();
    // The writer stays open, so the rows above exist only in the WAL.
    assert!(path.with_extension("db-wal").metadata().unwrap().len() > 0);
    let before_apps: Vec<(String, String)> = writer
        .prepare("SELECT id, revision FROM managed_apps ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    let store = StateStore::open(&path).unwrap();
    drop(writer);

    let copies = backups(dir.path());
    assert_eq!(copies.len(), 1);
    assert_eq!(mode(&copies[0]), 0o600);
    let copy = Connection::open(&copies[0]).unwrap();
    let copied_version: i64 = copy
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(copied_version, 2);
    for (table, rows) in [
        ("managed_apps", 2),
        ("accounts", 1),
        ("settings", 4),
        ("refresh_history", 2),
        ("job_status", 1),
    ] {
        assert_eq!(count(&copy, table), rows, "{table}");
    }

    let apps = store.list_managed_apps().unwrap();
    assert_eq!(apps.len(), 2);
    let active = store.managed_app("fixture-active").unwrap().unwrap();
    assert_eq!(active, app("fixture-active", now));
    let restored = store.managed_app("fixture-paused").unwrap().unwrap();
    assert!(!restored.auto_refresh);
    assert_eq!(restored.status, "needs_reauth");
    assert!(
        restored
            .recipe_json
            .contains("com.example.audit.FIXTURE.share")
    );
    let db = Connection::open(&path).unwrap();
    let after_apps: Vec<(String, String)> = db
        .prepare("SELECT id, revision FROM managed_apps ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(after_apps, before_apps);
    assert_eq!(store.list_accounts().unwrap().len(), 1);
    assert_eq!(
        store.list_accounts().unwrap()[0].cached_app_ids_remaining,
        Some(7)
    );
    assert_eq!(store.installations().unwrap(), vec![identity.clone()]);
    assert!(store.install_pending(&active).unwrap());
    assert_eq!(
        store
            .get_setting::<serde_json::Value>("refresh_retry:fixture-active")
            .unwrap(),
        Some(serde_json::json!({"attempt": 2}))
    );
    assert_eq!(
        store
            .get_setting::<serde_json::Value>("app_settings")
            .unwrap(),
        Some(serde_json::json!({"privacy_mode": true, "refresh_window_hours": 36}))
    );
    assert_eq!(
        store
            .get_setting::<(u64, Vec<u8>)>("protocol_profile")
            .unwrap(),
        Some((4, vec![1, 2, 3]))
    );
    assert_eq!(store.history().unwrap().len(), 2);
    assert_eq!(
        store.job_status::<serde_json::Value>("job-1").unwrap(),
        Some(serde_json::json!({"stage": "completed"}))
    );
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 3);
    drop(store);

    // A reopen does not migrate again and adds no copy.
    StateStore::open(&path).unwrap();
    assert_eq!(backups(dir.path()).len(), 1);
}

#[test]
fn failed_migration_leaves_release_v2_data_intact_and_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let db = release_v2_database(&path);
    db.execute_batch(
        "INSERT INTO settings VALUES ('install:phone:com.example.app', '{\"pending\":true}');
         CREATE TABLE refresh_retry (conflict INTEGER);",
    )
    .unwrap();
    drop(db);

    for attempt in 1..=5 {
        assert!(StateStore::open(&path).is_err());
        let db = Connection::open(&path).unwrap();
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 2);
        assert_eq!(count(&db, "settings"), 1);
        assert_eq!(backups(dir.path()).len(), attempt.min(3));
    }
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE refresh_retry;")
        .unwrap();
    let store = StateStore::open(&path).unwrap();
    assert_eq!(store.installations().unwrap().len(), 0);
    let db = Connection::open(&path).unwrap();
    assert_eq!(count(&db, "installations"), 1);
    assert_eq!(count(&db, "settings"), 0);
}

#[test]
fn a_write_waits_for_another_process_transaction_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let store = StateStore::open(&path).unwrap();
    let other = Connection::open(&path).unwrap();
    other
        .execute_batch("BEGIN IMMEDIATE; INSERT INTO settings VALUES ('held', '1');")
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("COMMIT;").unwrap();
    });
    store.set_setting("waiting", &true).unwrap();
    release.join().unwrap();
    assert_eq!(store.get_setting::<bool>("waiting").unwrap(), Some(true));
    assert_eq!(store.get_setting::<u8>("held").unwrap(), Some(1));
}
