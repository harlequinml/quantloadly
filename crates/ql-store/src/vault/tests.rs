use super::*;
use proptest::prelude::*;

fn device_store(path: &Path, secret: &[u8]) -> LocalVaultSecretStore {
    LocalVaultSecretStore::new_with_device_secret(path.to_path_buf(), secret)
}

#[test]
fn signing_key_candidates_do_not_overwrite_an_existing_vault_entry() {
    let dir = tempfile::tempdir().unwrap();
    let first = device_store(dir.path(), b"fixture device");
    let second = device_store(dir.path(), b"fixture device");
    for (store, candidate) in [(&first, "first key"), (&second, "second key")] {
        let key = store
            .get_or_insert_secret("test", "devkey", SecretString::new(candidate.to_owned()))
            .unwrap();
        assert_eq!(key.expose(), "first key");
    }
    assert_eq!(
        first
            .get_secret("test", "devkey")
            .unwrap()
            .unwrap()
            .expose(),
        "first key"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn migrating_legacy_vault_preserves_generated_values(
        values in proptest::collection::vec(any::<String>(), 1..7),
        device in proptest::collection::vec(any::<u8>(), 16..32),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let legacy = device_store(dir.path(), b"");
        for (i, secret) in values.iter().enumerate() {
            legacy.set_secret("fixture", &i.to_string(), &SecretString::new(secret.clone())).unwrap();
        }
        for _ in 0..2 {
            let vault = device_store(dir.path(), &device);
            for (i, expected) in values.iter().enumerate() {
                let actual = vault.get_secret("fixture", &i.to_string()).unwrap().unwrap();
                prop_assert_eq!(actual.expose(), expected);
            }
            let key = std::fs::read(dir.path().join(KEY_NAME)).unwrap();
            prop_assert_eq!(key.len(), KEY_FILE_LEN);
            prop_assert!(key.starts_with(KEY_MAGIC));
        }
    }
}

#[test]
fn device_bound_vault_round_trips_with_a_v2_key_file() {
    let dir = tempfile::tempdir().unwrap();
    let vault = device_store(dir.path(), b"device-a");
    let fixture = SecretString::new("test fixture".to_owned());
    vault.set_secret("app", "acct", &fixture).unwrap();
    assert_eq!(
        vault.get_secret("app", "acct").unwrap().unwrap().expose(),
        "test fixture"
    );

    let key = dir.path().join(KEY_NAME);
    let key_bytes = std::fs::read(&key).unwrap();
    assert_eq!(key_bytes.len(), KEY_FILE_LEN);
    assert!(key_bytes.starts_with(KEY_MAGIC));
    assert_eq!(key.metadata().unwrap().permissions().mode() & 0o777, 0o600);

    let encrypted = std::fs::read(dir.path().join("vault.enc")).unwrap();
    assert!(!encrypted.windows(12).any(|w| w == b"test fixture"));
    assert!(encrypted.len() as u64 <= MAX_VAULT_BYTES);
}

#[test]
fn legacy_vault_migrates_to_a_device_bound_key() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = device_store(dir.path(), b"");
    legacy
        .set_secret(
            "app",
            "acct",
            &SecretString::new("legacy secret".to_owned()),
        )
        .unwrap();
    let key = dir.path().join(KEY_NAME);
    assert_eq!(std::fs::read(&key).unwrap().len(), LEGACY_KEY_LEN);

    let vault = device_store(dir.path(), b"device-a");
    assert_eq!(
        vault.get_secret("app", "acct").unwrap().unwrap().expose(),
        "legacy secret"
    );
    let migrated = std::fs::read(&key).unwrap();
    assert_eq!(migrated.len(), KEY_FILE_LEN);
    assert!(migrated.starts_with(KEY_MAGIC));
    for path in [&key, &dir.path().join("vault.enc")] {
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!dir.path().join(PENDING_KEY_NAME).exists());
    // The migrated vault stays readable and the old key is retired.
    assert_eq!(
        vault.get_secret("app", "acct").unwrap().unwrap().expose(),
        "legacy secret"
    );
    assert!(legacy.get_secret("app", "acct").is_err());
}

#[test]
fn a_different_device_secret_cannot_decrypt_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let vault = device_store(dir.path(), b"device-a");
    vault
        .set_secret(
            "app",
            "acct",
            &SecretString::new("device secret".to_owned()),
        )
        .unwrap();
    let encrypted = std::fs::read(dir.path().join("vault.enc")).unwrap();

    let other = device_store(dir.path(), b"device-b");
    assert!(other.get_secret("app", "acct").is_err());
    assert!(
        other
            .set_secret("app", "new", &SecretString::new("nope".to_owned()))
            .is_err()
    );
    // Authentication failure must not destroy or replace the vault.
    assert_eq!(
        std::fs::read(dir.path().join("vault.enc")).unwrap(),
        encrypted
    );
    assert!(
        std::fs::read(dir.path().join(KEY_NAME))
            .unwrap()
            .starts_with(KEY_MAGIC)
    );
    assert_eq!(
        vault.get_secret("app", "acct").unwrap().unwrap().expose(),
        "device secret"
    );
}

#[test]
fn interrupted_migration_recovers_from_the_pending_key() {
    let dir = tempfile::tempdir().unwrap();
    device_store(dir.path(), b"")
        .set_secret("app", "acct", &SecretString::new("migrate me".to_owned()))
        .unwrap();
    let key_path = dir.path().join(KEY_NAME);
    let legacy_bytes = std::fs::read(&key_path).unwrap();

    let vault = device_store(dir.path(), b"device-a");
    let legacy_key = vault.load_key(false).unwrap();
    let map = vault.decrypt_vault(&legacy_key).unwrap().unwrap();
    // Publish the pending key and v2 ciphertext, but leave the legacy key
    // in place, exactly as a crash between the two renames would.
    let salt = [7u8; KEY_SALT_LEN];
    let device_key = VaultKey::Device {
        key: derive_device_key(b"device-a", &salt).unwrap(),
    };
    let key_file = key_file_bytes(&salt);
    let (ciphertext, nonce_bytes) = vault.encrypt_map(&map, &device_key).unwrap();
    vault
        .atomic_write(&dir.path().join(PENDING_KEY_NAME), &[&key_file])
        .unwrap();
    vault
        .atomic_write(&dir.path().join("vault.enc"), &[&nonce_bytes, &ciphertext])
        .unwrap();
    assert_eq!(std::fs::read(&key_path).unwrap(), legacy_bytes);

    let recovered = device_store(dir.path(), b"device-a");
    assert_eq!(
        recovered
            .get_secret("app", "acct")
            .unwrap()
            .unwrap()
            .expose(),
        "migrate me"
    );
    let key_bytes = std::fs::read(&key_path).unwrap();
    assert!(key_bytes.starts_with(KEY_MAGIC));
    assert!(!dir.path().join(PENDING_KEY_NAME).exists());
}

#[test]
fn near_limit_writes_are_readable_or_rejected_before_replacing_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let vault = device_store(dir.path(), b"device-a");
    let mut probe = Contents::new();
    probe.insert("svc\0acct".to_owned(), StoredValue(String::new()));
    let overhead = serde_json::to_vec(&probe).unwrap().len() as u64;
    let fits = MAX_VAULT_BYTES - (NONCE_LEN + TAG_LEN) as u64 - overhead;

    let value = SecretString::new("x".repeat(fits as usize));
    vault.set_secret("svc", "acct", &value).unwrap();
    assert_eq!(
        vault
            .get_secret("svc", "acct")
            .unwrap()
            .unwrap()
            .expose()
            .len() as u64,
        fits
    );
    let encrypted = dir.path().join("vault.enc");
    assert_eq!(
        std::fs::metadata(&encrypted).unwrap().len(),
        MAX_VAULT_BYTES
    );

    // One plaintext byte more cannot be stored; the good vault survives.
    let too_big = SecretString::new("y".repeat(fits as usize + 1));
    assert!(vault.set_secret("svc", "acct", &too_big).is_err());
    assert_eq!(
        vault
            .get_secret("svc", "acct")
            .unwrap()
            .unwrap()
            .expose()
            .len() as u64,
        fits
    );
    assert_eq!(
        std::fs::metadata(&encrypted).unwrap().len(),
        MAX_VAULT_BYTES
    );
}

#[test]
fn preserves_the_vault_when_key_or_ciphertext_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let vault = LocalVaultSecretStore::new(dir.path().to_path_buf());
    let fixture = SecretString::new("test fixture".to_owned());
    vault.set_secret("app", "first", &fixture).unwrap();
    let key = dir.path().join(".vault_key");
    let encrypted = dir.path().join("vault.enc");
    let original = std::fs::read(&encrypted).unwrap();
    for path in [&key, &encrypted, &dir.path().join("vault.lock")] {
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    std::fs::rename(&key, dir.path().join("key-backup")).unwrap();
    assert!(vault.set_secret("app", "second", &fixture).is_err());
    assert!(!key.exists());
    assert_eq!(std::fs::read(&encrypted).unwrap(), original);

    std::fs::rename(dir.path().join("key-backup"), &key).unwrap();
    std::fs::write(&encrypted, &original[..NONCE_LEN]).unwrap();
    assert!(vault.set_secret("app", "second", &fixture).is_err());
    assert_eq!(std::fs::read(&encrypted).unwrap(), original[..NONCE_LEN]);
}

#[test]
fn rejects_oversized_ciphertext_without_touching_the_previous_vault() {
    let dir = tempfile::tempdir().unwrap();
    let vault = LocalVaultSecretStore::new(dir.path().to_path_buf());
    let fixture = SecretString::new("test fixture".to_owned());
    vault.set_secret("app", "first", &fixture).unwrap();
    let encrypted = dir.path().join("vault.enc");
    let original = std::fs::read(&encrypted).unwrap();

    let file = OpenOptions::new().write(true).open(&encrypted).unwrap();
    file.set_len(MAX_VAULT_BYTES + 1).unwrap();
    drop(file);
    assert!(vault.get_secret("app", "first").is_err());
    assert!(vault.set_secret("app", "second", &fixture).is_err());
    assert_eq!(
        std::fs::metadata(&encrypted).unwrap().len(),
        MAX_VAULT_BYTES + 1
    );
    let after = std::fs::read(&encrypted).unwrap();
    assert_eq!(&after[..original.len()], original.as_slice());
}

#[test]
fn retains_writes_from_independent_vault_instances() {
    let dir = tempfile::tempdir().unwrap();
    std::thread::scope(|scope| {
        for worker in 0..4 {
            let path = dir.path().to_owned();
            scope.spawn(move || {
                let vault = LocalVaultSecretStore::new(path);
                for item in 0..8 {
                    vault
                        .set_secret(
                            "app",
                            &format!("{worker}-{item}"),
                            &SecretString::new("test fixture".to_owned()),
                        )
                        .unwrap();
                }
            });
        }
    });

    let vault = LocalVaultSecretStore::new(dir.path().to_owned());
    let _lock = vault.lock().unwrap();
    assert_eq!(vault.read_map().unwrap().unwrap().len(), 32);
}

#[test]
fn unreadable_vault_is_quarantined_without_deleting_anything() {
    let dir = tempfile::tempdir().unwrap();
    let original = device_store(dir.path(), b"device-a");
    original
        .set_secret("app", "acct", &SecretString::new("kept".to_owned()))
        .unwrap();
    assert!(!original.quarantine_unreadable().unwrap());
    assert!(dir.path().join("vault.enc").is_file());

    let moved = device_store(dir.path(), b"device-b");
    let error = moved.get_secret("app", "acct").unwrap_err();
    assert_eq!(error.code, ErrorCode::VaultUnreadable);
    let before = std::fs::read(dir.path().join("vault.enc")).unwrap();
    assert!(moved.quarantine_unreadable().unwrap());
    let kept: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(".unreadable-"))
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    let saved = kept
        .iter()
        .find(|name| name.starts_with("vault.enc"))
        .unwrap();
    assert_eq!(std::fs::read(dir.path().join(saved)).unwrap(), before);

    moved
        .set_secret("app", "acct", &SecretString::new("fresh".to_owned()))
        .unwrap();
    assert_eq!(
        moved.get_secret("app", "acct").unwrap().unwrap().expose(),
        "fresh"
    );
}
