use std::collections::HashMap;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::OnceLock;

use aes_gcm::{AeadInOut, Aes256Gcm, KeyInit, Nonce};
use hkdf::Hkdf;
use ql_types::{ErrorCode, QlError, SecretString};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2_v10::{Digest, Sha256};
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
        let store = Self::new(crate::app_support_dir()?);
        #[cfg(target_os = "macos")]
        if store.device_secret.is_none() {
            return Err(vault_error(
                "Cannot read the Mac identity. Retry without changing the vault.",
            ));
        }
        Ok(store)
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

    /// Moves an unreadable vault aside so a new one can be created. Nothing is
    /// deleted: the ciphertext and key files keep a `.unreadable-<time>` suffix
    /// and can be restored on the Mac that created them. Returns `false` and
    /// changes nothing when the current vault still opens.
    pub fn quarantine_unreadable(&self) -> Result<bool, QlError> {
        let _lock = self.lock()?;
        match self.read_map() {
            Ok(_) => return Ok(false),
            Err(error) if error.code != ErrorCode::VaultUnreadable => return Err(error),
            Err(_) => {}
        }
        let suffix = format!(
            "unreadable-{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ")
        );
        for name in ["vault.enc", KEY_NAME, PENDING_KEY_NAME] {
            let source = self.vault_dir.join(name);
            if std::fs::symlink_metadata(&source).is_ok() {
                std::fs::rename(&source, self.vault_dir.join(format!("{name}.{suffix}")))
                    .map_err(vault_error)?;
            }
        }
        File::open(&self.vault_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(vault_error)?;
        Ok(true)
    }

    fn lock(&self) -> Result<VaultLock, QlError> {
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
        Ok(VaultLock(lock))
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
                return Err(unreadable("vault key is missing"));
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
            Err(unreadable("invalid key length or format"))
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
            return Err(unreadable(format!(
                "vault ciphertext exceeds the {} byte limit",
                MAX_VAULT_BYTES
            )));
        }
        if length < (NONCE_LEN + TAG_LEN) as u64 {
            return Err(unreadable("vault ciphertext is truncated"));
        }
        let mut nonce_bytes = [0; NONCE_LEN];
        file.read_exact(&mut nonce_bytes).map_err(vault_error)?;
        let nonce = Nonce::try_from(nonce_bytes.as_slice()).map_err(vault_error)?;
        let mut buf = Zeroizing::new(Vec::new());
        file.read_to_end(&mut buf).map_err(vault_error)?;
        key.cipher()?
            .decrypt_in_place(&nonce, AAD, &mut *buf)
            .map_err(|_| unreadable("vault authentication failed"))?;
        serde_json::from_slice(&buf)
            .map(Some)
            .map_err(|_| unreadable("invalid vault contents"))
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

// Cache successes only. A failed ioreg invocation must be retried.
static DEVICE_ID: OnceLock<Zeroizing<Vec<u8>>> = OnceLock::new();

fn read_device_identity() -> Option<Zeroizing<Vec<u8>>> {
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
}

/// Device identity for HKDF input keying material.
fn device_identity() -> Option<Zeroizing<Vec<u8>>> {
    if let Some(id) = DEVICE_ID.get() {
        return Some(id.clone());
    }
    let id = read_device_identity()?;
    Some(DEVICE_ID.get_or_init(|| id).clone())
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
    let hkdf = Hkdf::<Sha256>::new(Some(salt), secret);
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

/// Unlocks explicitly so a descriptor copy held by a spawning child cannot keep
/// other processes waiting for the vault after this guard ends.
struct VaultLock(File);

impl Drop for VaultLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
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

/// The vault exists but this Mac cannot decrypt it, for example after moving
/// the data to another Mac. The files stay untouched until the user recovers.
fn unreadable(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::VaultUnreadable,
        format!("Local vault: {error}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
