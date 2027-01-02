use super::*;
use proptest::prelude::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn sqlite_store_round_trips_accounts_apps_and_settings() {
    let store = StateStore::open_in_memory().unwrap();
    let acct = AccountRecord {
        apple_id: "user@example.invalid".to_owned(),
        team_id: Some("TEAM123456".to_owned()),
        team_name: Some("Personal Team".to_owned()),
        is_paid: false,
        anisette_origin: "mac".to_owned(),
        cached_app_ids_remaining: Some(8),
        cached_at: Some(Utc::now()),
    };
    store.upsert_account(&acct).unwrap();
    let list = store.list_accounts().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].cached_app_ids_remaining, Some(8));

    store.set_setting("chunk_mb", &4usize).unwrap();
    assert_eq!(store.get_setting::<usize>("chunk_mb").unwrap(), Some(4));
    store.delete_setting("chunk_mb").unwrap();
    assert_eq!(store.get_setting::<usize>("chunk_mb").unwrap(), None);
}

#[test]
fn memory_secret_store_round_trips_and_deletes() {
    let secrets = MemorySecretStore::default();
    secrets
        .set_secret(
            "com.quantloadly.app",
            "acct",
            &SecretString::new("pw".to_owned()),
        )
        .unwrap();
    assert_eq!(
        secrets
            .get_secret("com.quantloadly.app", "acct")
            .unwrap()
            .unwrap()
            .expose(),
        "pw"
    );
    secrets
        .delete_secret("com.quantloadly.app", "acct")
        .unwrap();
    assert!(
        secrets
            .get_secret("com.quantloadly.app", "acct")
            .unwrap()
            .is_none()
    );
}

#[test]
fn local_vault_round_trips_encrypts_and_deletes() {
    let dir = std::env::temp_dir().join(format!("ql-vault-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let vault = LocalVaultSecretStore::new(dir.clone());
    assert!(vault.get_secret("svc", "acct").unwrap().is_none());
    vault
        .set_secret(
            "svc",
            "acct",
            &SecretString::new("super-secret-token".to_owned()),
        )
        .unwrap();
    assert_eq!(
        vault.get_secret("svc", "acct").unwrap().unwrap().expose(),
        "super-secret-token"
    );
    let raw = std::fs::read(dir.join("vault.enc")).unwrap();
    assert!(
        !raw.windows(b"super-secret-token".len())
            .any(|w| w == b"super-secret-token")
    );
    let mode = std::fs::metadata(dir.join("vault.enc"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    vault.delete_secret("svc", "acct").unwrap();
    assert!(vault.get_secret("svc", "acct").unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

fn managed_app_fixture(now: chrono::DateTime<Utc>) -> ManagedAppRecord {
    ManagedAppRecord {
        id: "UDID1:com.spotify.client.OLD".to_owned(),
        device_udid: "UDID1".to_owned(),
        apple_id: "user@example.invalid".to_owned(),
        team_id: "TEAM1".to_owned(),
        original_bundle_id: "com.spotify.client".to_owned(),
        signed_bundle_id: "com.spotify.client.OLD".to_owned(),
        app_name: "Spotify".to_owned(),
        ipa_storage_path: "/tmp/spotify.ipa".to_owned(),
        recipe_json: "{}".to_owned(),
        signing_mode: "apple_id_sideload".to_owned(),
        cert_expires_at: Some(now + chrono::Duration::days(365)),
        profile_expires_at: now + chrono::Duration::days(7),
        auto_refresh: true,
        last_refreshed_at: Some(now - chrono::Duration::minutes(10)),
        last_error: None,
        status: "active".to_owned(),
    }
}

proptest! {
    #[test]
    fn managed_app_upsert_matches_transactional_model(
        writes in proptest::collection::vec((0..6u8, 0..3u8, 0..4u8, 0..4u8, any::<bool>()), 1..31)
    ) {
        type AppKey = (u8, u8, u8);
        let store = StateStore::open_in_memory().unwrap();
        store.lock().unwrap().execute_batch(
            "CREATE TRIGGER reject_fixture BEFORE INSERT ON managed_apps
             WHEN NEW.app_name = 'reject' BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
        ).unwrap();
        let mut expected = std::collections::BTreeMap::<u8, AppKey>::new();
        let mut rec = managed_app_fixture(Utc::now());
        for (id, device, original, signed, reject) in writes {
            rec.id = id.to_string();
            let render_id = |prefix: &str, key| {
                let text = format!("{prefix}{key}");
                if id % 2 == 0 { text.to_ascii_uppercase() } else { text }
            };
            rec.device_udid = render_id("device", device);
            rec.original_bundle_id = render_id("original", original);
            rec.signed_bundle_id = render_id("signed", signed);
            rec.app_name = if reject { "reject" } else { "sample" }.to_owned();
            prop_assert_eq!(store.upsert_managed_app(&rec).is_err(), reject);
            if !reject {
                expected.retain(|_, old| {
                    let (old_device, old_original, old_signed) = *old;
                    old_device != device || (old_original != original && old_signed != signed)
                });
                expected.insert(id, (device, original, signed));
            }
            let actual = store.list_managed_apps().unwrap().into_iter().map(|app| {
                let tail = |text: &str| text.chars().last().unwrap().to_digit(10).unwrap() as u8;
                (app.id.parse::<u8>().unwrap(), (
                    tail(&app.device_udid), tail(&app.original_bundle_id), tail(&app.signed_bundle_id),
                ))
            }).collect::<std::collections::BTreeMap<_, _>>();
            prop_assert_eq!(&actual, &expected);
        }
    }
}

#[test]
fn upsert_managed_app_deduplicates_same_app_on_same_device() {
    let store = StateStore::open_in_memory().unwrap();
    let now = Utc::now();
    let rec1 = managed_app_fixture(now);
    store.upsert_managed_app(&rec1).unwrap();
    let mut rec2 = rec1.clone();
    rec2.id = "UDID1:com.spotify.client.NEW".to_owned();
    rec2.signed_bundle_id = "com.spotify.client.NEW".to_owned();
    rec2.last_refreshed_at = Some(now);
    store.upsert_managed_app(&rec2).unwrap();

    let apps = store.list_managed_apps().unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].signed_bundle_id, "com.spotify.client.NEW");

    rec2.apple_id = "updated@example.invalid".to_owned();
    rec2.team_id = "TEAM2".to_owned();
    store.upsert_managed_app(&rec2).unwrap();
    assert_eq!(store.list_managed_apps().unwrap()[0].team_id, "TEAM2");
    assert_eq!(
        store.list_managed_apps().unwrap()[0].apple_id,
        "updated@example.invalid"
    );

    store
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_new_app BEFORE INSERT ON managed_apps
         WHEN NEW.id = 'rejected' BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )
        .unwrap();
    rec2.id = "rejected".to_owned();
    assert!(store.upsert_managed_app(&rec2).is_err());
    assert_eq!(store.list_managed_apps().unwrap().len(), 1);

    store
        .lock()
        .unwrap()
        .execute("UPDATE managed_apps SET profile_expires_at = 'invalid'", [])
        .unwrap();
    assert!(store.list_managed_apps().is_err());
}
#[test]
fn failed_publication_keeps_pending_and_prevents_use_of_stale_source() {
    let store = StateStore::open_in_memory().unwrap();
    let app = managed_app_fixture(Utc::now());
    store.upsert_managed_app(&app).unwrap();
    let identity = from_managed(&app);
    store.begin_install(&identity).unwrap();
    store.lock().unwrap().execute_batch(
        "CREATE TRIGGER interrupt_update BEFORE UPDATE ON managed_apps BEGIN SELECT RAISE(ABORT,'fixture'); END;"
    ).unwrap();
    assert!(store.commit_install(&identity, false).is_err());
    assert!(store.install_pending(&app).unwrap());
    assert_eq!(store.managed_app(&app.id).unwrap(), Some(app));
}

#[test]
fn deleting_legacy_inputs_preserves_the_original_signing_identity() {
    let store = StateStore::open_in_memory().unwrap();
    let app = managed_app_fixture(Utc::now());
    store.upsert_managed_app(&app).unwrap();
    store.take_managed_app(&app.id).unwrap();
    assert_eq!(store.installations().unwrap(), vec![from_managed(&app)]);
}

#[test]
fn refresh_reservation_is_shared_across_state_connections() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let first = StateStore::open(&path).unwrap();
    let second = StateStore::open(&path).unwrap();
    let guard = first.try_refresh_guard().unwrap().unwrap();
    assert!(first.try_refresh_guard().unwrap().is_none());
    assert!(second.try_refresh_guard().unwrap().is_none());
    drop(guard);
    assert!(second.try_refresh_guard().unwrap().is_some());
}

#[test]
fn sign_in_reservation_is_shared_across_state_connections() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let first = StateStore::open(&path).unwrap();
    let second = StateStore::open(&path).unwrap();
    let guard = first.try_sign_in_guard().unwrap().unwrap();
    assert!(first.try_sign_in_guard().unwrap().is_none());
    assert!(second.try_sign_in_guard().unwrap().is_none());
    drop(guard);
    assert!(second.try_sign_in_guard().unwrap().is_some());
}

#[test]
fn setting_updates_from_several_connections_are_not_lost() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    StateStore::open(&path).unwrap();
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let store = StateStore::open(&path).unwrap();
            std::thread::spawn(move || {
                for _ in 0..25 {
                    store
                        .update_setting("counter", |count: &mut u32| {
                            *count += 1;
                            Ok(())
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let store = StateStore::open(&path).unwrap();
    assert_eq!(store.get_setting::<u32>("counter").unwrap(), Some(100));

    // A failed change saves nothing, and a damaged value starts anew.
    let failed = store.update_setting("counter", |count: &mut u32| {
        *count = 0;
        Err::<(), _>(QlError::new(ErrorCode::Internal, "fixture", false))
    });
    assert!(failed.is_err());
    assert_eq!(store.get_setting::<u32>("counter").unwrap(), Some(100));
    store.set_setting("counter", &"damaged").unwrap();
    store
        .update_setting("counter", |count: &mut u32| {
            *count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(store.get_setting::<u32>("counter").unwrap(), Some(1));
}

// Child processes briefly share every descriptor until exec closes it. A guard
// must release its lock explicitly, or a concurrent spawn keeps it held.
#[test]
fn guards_release_their_locks_while_other_threads_spawn_processes() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open(&dir.path().join("state.db")).unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let spawners: Vec<_> = (0..4)
        .map(|_| {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = std::process::Command::new("/usr/bin/true").status();
                }
            })
        })
        .collect();
    let mut busy = 0;
    for _ in 0..3000 {
        match store.reserve_install("phone") {
            Ok(guard) => drop(guard),
            Err(error) if error.code == ErrorCode::DeviceBusy => busy += 1,
            Err(error) => panic!("{error:?}"),
        }
        match store.try_refresh_guard() {
            Ok(Some(guard)) => drop(guard),
            Ok(None) => busy += 1,
            Err(error) => panic!("{error:?}"),
        }
    }
    stop.store(true, Ordering::Relaxed);
    for spawner in spawners {
        spawner.join().unwrap();
    }
    assert_eq!(busy, 0, "a released guard was still held");
}

#[test]
fn menu_snapshot_omits_only_the_recipe_and_does_not_mutate_it() {
    let store = StateStore::open_in_memory().unwrap();
    let mut app = managed_app_fixture(Utc::now());
    app.recipe_json = r#"{"custom_name":"Keep this"}"#.into();
    store.upsert_managed_app(&app).unwrap();
    let mut expected = app.clone();
    expected.recipe_json.clear();
    assert_eq!(store.menu_apps().unwrap(), vec![expected]);
    assert_eq!(store.list_managed_apps().unwrap(), vec![app]);
}
