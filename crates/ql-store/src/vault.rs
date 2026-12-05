use std::collections::HashMap;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::LazyLock;

use aes_gcm::{AeadInOut, Aes256Gcm, KeyInit, Nonce};
use hkdf::Hkdf;
use ql_types::{ErrorCode, QlError, SecretString};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sha2_v10::Sha256 as HkdfSha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::SecretStore;

const NONCE_LEN: usize = 12;
/// AES-GCM authentication tag length appended to every ciphertext.
const TAG_LEN: usize = 16;
const AAD: &[u8] = b"ql-vault-v1";
/// Magic + version prefix for the device-bound key file (`QLVK2\0`).
const KEY_MAGIC: &[u8] = b"QLVK2\0";
const KEY_SALT_LEN: usize = 32;
const KEY_FILE_LEN: usize = KEY_MAGIC.len() + KEY_SALT_LEN;
const LEGACY_KEY_LEN: usize = 32;
const HKDF_INFO: &[u8] = b"quantloadly-vault-v2";
const KEY_NAME: &str = ".vault_key";
/// Key file written before the migrated ciphertext so an interrupted
/// migration can still be completed by a later read.
const PENDING_KEY_NAME: &str = ".vault_key.v2";
/// Upper bound for the encrypted vault payload. Prevents unbounded reads of a
/// corrupted or tampered ciphertext file while leaving ample room for session data.
pub const MAX_VAULT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
#[serde(transparent)]
struct StoredValue(String);

type Contents = HashMap<String, StoredValue>;

/// Device-bound secret used as HKDF input keying material. Never written to disk.
struct DeviceSecret(Zeroizing<Vec<u8>>);

impl DeviceSecret {
    fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for DeviceSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceSecret(<redacted>)")
    }
}

/// The two on-disk key generations understood by the vault.
enum VaultKey {
    /// Legacy 32-byte random key stored next to the vault.
    Legacy {
        raw: Zeroizing<[u8; LEGACY_KEY_LEN]>,
    },
    /// AES key derived from the device identity and the salt in `.vault_key`.
    Device { key: Zeroizing<[u8; 32]> },
}

impl VaultKey {
    fn cipher(&self) -> Result<Aes256Gcm, QlError> {
        match self {
            Self::Legacy { raw } => legacy_cipher(raw),
            Self::Device { key } => Aes256Gcm::new_from_slice(&key[..]).map_err(vault_error),
        }
    }

    fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy { .. })
    }
}

/// Local AES-GCM vault for existing installations and ad-hoc builds.
///
/// `.vault_key` is public: `QLVK2\0` plus a random 32-byte salt. The AES key is
/// `HKDF-SHA256(device UUID, salt, "quantloadly-vault-v2")`, so copying the
/// vault directory to another Mac yields no usable key material.
#[derive(Debug)]
pub struct LocalVaultSecretStore {
    vault_dir: PathBuf,
    device_secret: Option<DeviceSecret>,
}

impl LocalVaultSecretStore {
    /// Uses the host `IOPlatformUUID` so the vault follows the Mac rather than
    /// the code signature. Falls back to a legacy random key when unavailable.
    #[must_use]
    pub fn new(vault_dir: PathBuf) -> Self {
        Self {
            vault_dir,
            device_secret: device_identity().map(DeviceSecret),
        }
    }

    /// Builds a store bound to an explicit device secret. Intended for tests
    /// and for callers that already resolved a stable device identifier. An
    /// empty secret disables device binding and keeps the legacy random key.
    #[must_use]
    pub fn new_with_device_secret(vault_dir: PathBuf, secret: &[u8]) -> Self {
        Self {
            vault_dir,
            device_secret: (!secret.is_empty())
                .then(|| DeviceSecret(Zeroizing::new(secret.to_vec()))),
        }
    }

    pub fn default_location() -> Result<Self, QlError> {
        Ok(Self::new(crate::app_support_dir()?))
    }

    /// Stores a candidate only if the vault entry is still absent.
    pub fn get_or_insert_secret(
        &self,
        service: &str,
        account: &str,
        candidate: SecretString,
    ) -> Result<SecretString, QlError> {
        let _lock = self.lock()?;
        let map = self.read_map()?;
        let create_key = map.is_none();
        let mut map = map.unwrap_or_default();
        let key = format!("{service}\0{account}");
        if let Some(stored) = map.get(&key) {
            return Ok(SecretString::new(stored.0.clone()));
        }
        map.insert(key, StoredValue(candidate.expose().to_owned()));
        self.write_map(&map, create_key)?;
        Ok(candidate)
    }

    /// Deletes matching entries in one locked vault update.
    pub fn delete_matching(
        &self,
        service: &str,
        matches: impl Fn(&str) -> bool,
    ) -> Result<(), QlError> {
        let _lock = self.lock()?;
        if let Some(mut map) = self.read_map()? {
            let before = map.len();
            map.retain(|key, _| {
                !key.split_once('\0')
                    .is_some_and(|(entry_service, account)| {
                        entry_service == service && matches(account)
                    })
            });
            if map.len() != before {
                self.write_map(&map, false)?;
            }
        }
        Ok(())
    }

    fn lock(&self) -> Result<File, QlError> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.vault_dir)
            .map_err(vault_error)?;
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.vault_dir)
            .map_err(vault_error)?;
        dir.set_permissions(Permissions::from_mode(0o700))
            .map_err(vault_error)?;

        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.vault_dir.join("vault.lock"))
            .map_err(vault_error)?;
        check_private_file(&lock).map_err(vault_error)?;
        lock.lock().map_err(vault_error)?;
        Ok(lock)
    }

    fn load_key(&self, create_key: bool) -> Result<VaultKey, QlError> {
        let path = self.vault_dir.join(KEY_NAME);
        let mut bytes = Zeroizing::new(Vec::with_capacity(KEY_FILE_LEN));
        match open_private_file(&path) {
            Ok(file) => {
                file.take((KEY_FILE_LEN + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(vault_error)?;
            }
            Err(e) if create_key && e.kind() == io::ErrorKind::NotFound => {
                return self.create_key(&path);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(vault_error("vault key is missing"));
            }
            Err(e) => return Err(vault_error(e)),
        }

        if bytes.len() == KEY_FILE_LEN && bytes.starts_with(KEY_MAGIC) {
            let secret = self
                .device_secret
                .as_ref()
                .ok_or_else(|| vault_error("device-bound vault key has no device secret"))?;
            let salt: [u8; KEY_SALT_LEN] =
                bytes[KEY_MAGIC.len()..].try_into().map_err(vault_error)?;
            let key = derive_device_key(secret.expose(), &salt)?;
            Ok(VaultKey::Device { key })
        } else if bytes.len() == LEGACY_KEY_LEN {
            let raw: [u8; LEGACY_KEY_LEN] = bytes.as_slice().try_into().map_err(vault_error)?;
            Ok(VaultKey::Legacy {
                raw: Zeroizing::new(raw),
            })
        } else {
            Err(vault_error("invalid key length or format"))
        }
    }

    fn create_key(&self, path: &Path) -> Result<VaultKey, QlError> {
        if let Some(secret) = &self.device_secret {
            let mut salt = [0u8; KEY_SALT_LEN];
            rand::thread_rng().fill_bytes(&mut salt);
            let key = derive_device_key(secret.expose(), &salt)?;
            let key_file = key_file_bytes(&salt);
            self.atomic_write(path, &[&key_file])?;
            Ok(VaultKey::Device { key })
        } else {
            // No stable device identity: keep the legacy random-key behavior.
            let mut raw = Zeroizing::new([0u8; LEGACY_KEY_LEN]);
            rand::thread_rng().fill_bytes(raw.as_mut());
            self.atomic_write(path, &[&raw[..]])?;
            Ok(VaultKey::Legacy { raw })
        }
    }

    /// A pending key from an interrupted migration, if it decrypts the vault.
    fn load_pending_key(&self) -> Option<(VaultKey, Zeroizing<Vec<u8>>)> {
        let secret = self.device_secret.as_ref()?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(KEY_FILE_LEN));
        let file = open_private_file(&self.vault_dir.join(PENDING_KEY_NAME)).ok()?;
        file.take((KEY_FILE_LEN + 1) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() != KEY_FILE_LEN || !bytes.starts_with(KEY_MAGIC) {
            return None;
        }
        let salt: [u8; KEY_SALT_LEN] = bytes[KEY_MAGIC.len()..].try_into().ok()?;
        let key = derive_device_key(secret.expose(), &salt).ok()?;
        Some((VaultKey::Device { key }, bytes))
    }

    /// Decrypts and parses the ciphertext file. `Ok(None)` when it is absent.
    fn decrypt_vault(&self, key: &VaultKey) -> Result<Option<Contents>, QlError> {
        let mut file = match open_private_file(&self.vault_dir.join("vault.enc")) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(vault_error(e)),
        };
        let length = file.metadata().map_err(vault_error)?.len();
        if length > MAX_VAULT_BYTES {
            return Err(vault_error(format!(
                "vault ciphertext exceeds the {} byte limit",
                MAX_VAULT_BYTES
            )));
        }
        if length < (NONCE_LEN + TAG_LEN) as u64 {
            return Err(vault_error("vault ciphertext is truncated"));
        }
        let mut nonce_bytes = [0; NONCE_LEN];
        file.read_exact(&mut nonce_bytes).map_err(vault_error)?;
        let nonce = Nonce::try_from(nonce_bytes.as_slice()).map_err(vault_error)?;
        let mut buf = Zeroizing::new(Vec::new());
        file.read_to_end(&mut buf).map_err(vault_error)?;
        key.cipher()?
            .decrypt_in_place(&nonce, AAD, &mut *buf)
            .map_err(|_| vault_error("vault authentication failed"))?;
        serde_json::from_slice(&buf)
            .map(Some)
            .map_err(|_| vault_error("invalid vault contents"))
    }

    /// Post-read maintenance: complete or discard interrupted migrations.
    fn finish_read(&self, key: &VaultKey, map: &Contents) -> Result<(), QlError> {
        match key {
            VaultKey::Legacy { .. } if self.device_secret.is_some() => {
                self.migrate_legacy(map)?;
            }
            _ => {
                let _ = std::fs::remove_file(self.vault_dir.join(PENDING_KEY_NAME));
            }
        }
        Ok(())
    }

    /// Rewrites the legacy vault under a device-bound key. The pending key is
    /// published first so a crash at any point leaves a recoverable vault.
    fn migrate_legacy(&self, map: &Contents) -> Result<(), QlError> {
        let secret = self
            .device_secret
            .as_ref()
            .ok_or_else(|| vault_error("device-bound vault key has no device secret"))?;
        let mut salt = [0u8; KEY_SALT_LEN];
        rand::thread_rng().fill_bytes(&mut salt);
        let key = VaultKey::Device {
            key: derive_device_key(secret.expose(), &salt)?,
        };
        let key_file = key_file_bytes(&salt);
        let (ciphertext, nonce_bytes) = self.encrypt_map(map, &key)?;

        let pending = self.vault_dir.join(PENDING_KEY_NAME);
        self.atomic_write(&pending, &[&key_file])?;
        self.atomic_write(
            &self.vault_dir.join("vault.enc"),
            &[&nonce_bytes, &ciphertext],
        )?;
        self.atomic_write(&self.vault_dir.join(KEY_NAME), &[&key_file])?;
        let _ = std::fs::remove_file(&pending);
        Ok(())
    }

    /// Serializes and encrypts the map as `(ciphertext, nonce)`, enforcing the
    /// size limit before any ciphertext exists so an oversized write cannot
    /// replace a good vault.
    fn encrypt_map(
        &self,
        map: &Contents,
        key: &VaultKey,
    ) -> Result<(Zeroizing<Vec<u8>>, [u8; NONCE_LEN]), QlError> {
        let mut buf = Zeroizing::new(serde_json::to_vec(map).map_err(vault_error)?);
        let max_plaintext = MAX_VAULT_BYTES - ((NONCE_LEN + TAG_LEN) as u64);
        if buf.len() as u64 > max_plaintext {
            return Err(vault_error(format!(
                "vault contents exceed the {} byte limit",
                MAX_VAULT_BYTES
            )));
        }
        let mut nonce_bytes = [0; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::try_from(nonce_bytes.as_slice()).map_err(vault_error)?;
        key.cipher()?
            .encrypt_in_place(&nonce, AAD, &mut *buf)
            .map_err(|_| vault_error("vault encryption failed"))?;
        Ok((buf, nonce_bytes))
    }

    fn read_map(&self) -> Result<Option<Contents>, QlError> {
        match std::fs::metadata(self.vault_dir.join("vault.enc")) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(vault_error(e)),
        }
        let key = self.load_key(false)?;
        match self.decrypt_vault(&key) {
            Ok(Some(map)) => {
                self.finish_read(&key, &map)?;
                Ok(Some(map))
            }
            Ok(None) => Ok(None),
            // A crash between the two renames of a migration leaves a legacy
            // key beside v2 ciphertext; the pending key still decrypts it.
            Err(error) => {
                if key.is_legacy()
                    && let Some((pending_key, pending_bytes)) = self.load_pending_key()
                    && let Ok(Some(map)) = self.decrypt_vault(&pending_key)
                {
                    self.atomic_write(&self.vault_dir.join(KEY_NAME), &[&pending_bytes])?;
                    let _ = std::fs::remove_file(self.vault_dir.join(PENDING_KEY_NAME));
                    return Ok(Some(map));
                }
                Err(error)
            }
        }
    }

    fn write_map(&self, map: &Contents, create_key: bool) -> Result<(), QlError> {
        let key = self.load_key(create_key)?;
        let (buf, nonce_bytes) = self.encrypt_map(map, &key)?;
        self.atomic_write(&self.vault_dir.join("vault.enc"), &[&nonce_bytes, &buf])?;
        // Older versions used this fixed staging name. Clean it after publication.
        let _ = std::fs::remove_file(self.vault_dir.join("vault.enc.tmp"));
        let _ = std::fs::remove_file(self.vault_dir.join(PENDING_KEY_NAME));
        Ok(())
    }

    fn atomic_write(&self, path: &Path, parts: &[&[u8]]) -> Result<(), QlError> {
        let mut temporary =
            tempfile::NamedTempFile::new_in(&self.vault_dir).map_err(vault_error)?;
        for part in parts {
            temporary.write_all(part).map_err(vault_error)?;
        }
        temporary.as_file().sync_all().map_err(vault_error)?;
        temporary.persist(path).map_err(vault_error)?;
        File::open(&self.vault_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(vault_error)
    }
}

impl SecretStore for LocalVaultSecretStore {
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<SecretString>, QlError> {
        let _lock = self.lock()?;
        let value = self
            .read_map()?
            .and_then(|mut map| map.remove(&format!("{service}\0{account}")));
        Ok(value.map(|mut secret| SecretString::new(std::mem::take(&mut secret.0))))
    }

    fn set_secret(
        &self,
        service: &str,
        account: &str,
        value: &SecretString,
    ) -> Result<(), QlError> {
        let _lock = self.lock()?;
        let map = self.read_map()?;
        let create_key = map.is_none();
        let mut map = map.unwrap_or_default();
        map.insert(
            format!("{service}\0{account}"),
            StoredValue(value.expose().to_owned()),
        );
        self.write_map(&map, create_key)
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<(), QlError> {
        let _lock = self.lock()?;
        if let Some(mut map) = self.read_map()?
            && map.remove(&format!("{service}\0{account}")).is_some()
        {
            self.write_map(&map, false)?;
        }
        Ok(())
    }
}

/// Reads the `IOPlatformUUID` once per process; `None` when unavailable so the
/// store falls back to the legacy random-key behavior.
static DEVICE_ID: LazyLock<Option<Zeroizing<Vec<u8>>>> = LazyLock::new(|| {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/usr/sbin/ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_platform_uuid(&String::from_utf8_lossy(&output.stdout))
            .map(|uuid| Zeroizing::new(uuid.into_bytes()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
});

/// Device identity for HKDF input keying material.
fn device_identity() -> Option<Zeroizing<Vec<u8>>> {
    DEVICE_ID.clone()
}

/// Parses `"IOPlatformUUID" = "…"` out of `ioreg` output.
#[cfg(target_os = "macos")]
fn parse_platform_uuid(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim().trim_matches('"') != "IOPlatformUUID" {
            return None;
        }
        let value = value.trim().trim_matches('"');
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// AES key = HKDF-SHA256(ikm = device secret, salt = per-vault salt,
/// info = `b"quantloadly-vault-v2"`).
fn derive_device_key(secret: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, QlError> {
    let hkdf = Hkdf::<HkdfSha256>::new(Some(salt), secret);
    let mut key = Zeroizing::new([0u8; 32]);
    hkdf.expand(HKDF_INFO, key.as_mut())
        .map_err(|_| vault_error("vault key derivation failed"))?;
    Ok(key)
}

/// Public key file contents: magic/version header plus the random salt.
fn key_file_bytes(salt: &[u8; KEY_SALT_LEN]) -> Zeroizing<Vec<u8>> {
    let mut file = Zeroizing::new(Vec::with_capacity(KEY_FILE_LEN));
    file.extend_from_slice(KEY_MAGIC);
    file.extend_from_slice(salt);
    file
}

fn legacy_cipher(raw: &[u8; LEGACY_KEY_LEN]) -> Result<Aes256Gcm, QlError> {
    let mut hasher = Sha256::new();
    hasher.update(b"quantloadly-vault-v1:");
    hasher.update(raw);
    let mut digest = hasher.finalize();
    let cipher = Aes256Gcm::new_from_slice(&digest).map_err(vault_error);
    digest.as_mut_slice().zeroize();
    cipher
}

fn open_private_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    check_private_file(&file)?;
    Ok(file)
}

fn check_private_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.is_file() && metadata.permissions().mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected a private regular vault file",
        ))
    }
}

fn vault_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(ErrorCode::Internal, format!("Local vault: {error}"), false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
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
}
