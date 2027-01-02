//! SQLite (WAL) state store and device-bound vault (`zeroize`-backed).

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use ql_types::{ErrorCode, QlError, SecretString};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2_v10::{Digest, Sha256};

mod accounts;
mod installs;
mod managed_apps;
pub use installs::{HistoryEntry, Installation, from_managed};
mod vault;
pub use vault::LocalVaultSecretStore;

/// Secret storage abstraction (local vault in production, in-memory in tests).
pub trait SecretStore: Send + Sync {
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<SecretString>, QlError>;
    fn set_secret(&self, service: &str, account: &str, value: &SecretString)
    -> Result<(), QlError>;
    fn delete_secret(&self, service: &str, account: &str) -> Result<(), QlError>;
}

/// Optional compatibility adapter. Production uses LocalVaultSecretStore.
#[cfg(feature = "keychain")]
mod keychain {
    use super::*;
    /// Native macOS Security.framework Keychain implementation.
    #[derive(Debug, Default, Clone)]
    pub struct KeychainSecretStore;

    impl SecretStore for KeychainSecretStore {
        fn get_secret(
            &self,
            service: &str,
            account: &str,
        ) -> Result<Option<SecretString>, QlError> {
            match security_framework::passwords::get_generic_password(service, account) {
                Ok(bytes) => {
                    let s = String::from_utf8(bytes).map_err(|e| {
                        QlError::new(
                            ErrorCode::EnvKeychainLocked,
                            format!("keychain secret is not valid UTF-8: {e}"),
                            false,
                        )
                    })?;
                    Ok(Some(SecretString::new(s)))
                }
                Err(e) => {
                    let code = e.code();
                    // errSecItemNotFound = -25300
                    if code == -25300 {
                        return Ok(None);
                    }
                    Err(QlError::new(
                        ErrorCode::EnvKeychainLocked,
                        format!("keychain read failed (OSStatus {code}): {e}"),
                        true,
                    ))
                }
            }
        }

        fn set_secret(
            &self,
            service: &str,
            account: &str,
            value: &SecretString,
        ) -> Result<(), QlError> {
            let bytes = value.expose().as_bytes();
            if security_framework::passwords::set_generic_password(service, account, bytes).is_ok()
            {
                return Ok(());
            }
            // Retry once after deleting any stale entry (e.g. ad-hoc signature CDHash changed across builds).
            let _ = security_framework::passwords::delete_generic_password(service, account);
            security_framework::passwords::set_generic_password(service, account, bytes).map_err(
                |e| {
                    QlError::new(
                        ErrorCode::EnvKeychainLocked,
                        format!("keychain write failed (OSStatus {}): {e}", e.code()),
                        true,
                    )
                },
            )
        }

        fn delete_secret(&self, service: &str, account: &str) -> Result<(), QlError> {
            match security_framework::passwords::delete_generic_password(service, account) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(e) => Err(QlError::new(
                    ErrorCode::EnvKeychainLocked,
                    format!("keychain delete failed: {e}"),
                    true,
                )),
            }
        }
    }
}
#[cfg(feature = "keychain")]
pub use keychain::KeychainSecretStore;

/// In-memory secret store for deterministic CI tests.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    inner: Mutex<HashMap<(String, String), SecretString>>,
}

impl SecretStore for MemorySecretStore {
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<SecretString>, QlError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| QlError::new(ErrorCode::Internal, "secret store lock poisoned", false))?;
        Ok(guard
            .get(&(service.to_owned(), account.to_owned()))
            .cloned())
    }

    fn set_secret(
        &self,
        service: &str,
        account: &str,
        value: &SecretString,
    ) -> Result<(), QlError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| QlError::new(ErrorCode::Internal, "secret store lock poisoned", false))?;
        guard.insert((service.to_owned(), account.to_owned()), value.clone());
        Ok(())
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<(), QlError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| QlError::new(ErrorCode::Internal, "secret store lock poisoned", false))?;
        guard.remove(&(service.to_owned(), account.to_owned()));
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub apple_id: String,
    pub team_id: Option<String>,
    pub team_name: Option<String>,
    pub is_paid: bool,
    pub anisette_origin: String,
    pub cached_app_ids_remaining: Option<i64>,
    pub cached_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedAppRecord {
    pub id: String,
    pub device_udid: String,
    pub apple_id: String,
    pub team_id: String,
    pub original_bundle_id: String,
    pub signed_bundle_id: String,
    pub app_name: String,
    pub ipa_storage_path: String,
    pub recipe_json: String,
    pub signing_mode: String,
    pub cert_expires_at: Option<DateTime<Utc>>,
    pub profile_expires_at: DateTime<Utc>,
    pub auto_refresh: bool,
    pub last_refreshed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub status: String,
}

/// SQLite (WAL) state store owned exclusively by `quantloadlyd`.
pub struct StateStore {
    conn: Mutex<Connection>,
    database_path: Option<PathBuf>,
    refresh_in_progress: AtomicBool,
    target_installs: Mutex<HashSet<String>>,
}

pub struct RefreshGuard<'a> {
    _file: Option<std::fs::File>,
    in_progress: &'a AtomicBool,
}

/// Releases an advisory lock before closing its descriptor. A child process that
/// is being spawned holds a copy of every descriptor until exec closes it, and
/// `flock` stays held while any copy of the open file description remains.
fn release_lock(file: Option<std::fs::File>) {
    if let Some(file) = file {
        let _ = file.unlock();
    }
}

impl Drop for RefreshGuard<'_> {
    fn drop(&mut self) {
        release_lock(self._file.take());
        self.in_progress.store(false, Ordering::Release);
    }
}

/// Keeps two processes from signing in to Apple at the same time.
pub struct SignInGuard {
    _file: Option<std::fs::File>,
}

impl Drop for SignInGuard {
    fn drop(&mut self) {
        release_lock(self._file.take());
    }
}

/// Serializes installation on each target across GUI, CLI and helper processes.
pub struct InstallGuard<'a> {
    _file: Option<std::fs::File>,
    target: String,
    active: &'a Mutex<HashSet<String>>,
}

impl Drop for InstallGuard<'_> {
    fn drop(&mut self) {
        release_lock(self._file.take());
        if let Ok(mut active) = self.active.lock() {
            active.remove(&self.target);
        }
    }
}

impl StateStore {
    /// Opens the persistent database for this user; startup errors are surfaced to callers.
    pub fn open_default() -> Result<Self, QlError> {
        Self::open(&app_support_dir()?.join("state.db"))
    }

    /// Opens or creates a SQLite database at `path` with WAL journal mode and runs migrations.
    pub fn open(path: &Path) -> Result<Self, QlError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(state_io_error)?;
        }
        let lock = open_private_state_file(&path.with_extension("open.lock"))?;
        lock.lock().map_err(state_io_error)?;
        open_private_state_file(path)?;
        let conn = Connection::open(path).map_err(map_sql_err)?;
        let store = Self {
            conn: Mutex::new(conn),
            database_path: Some(path.to_owned()),
            refresh_in_progress: AtomicBool::new(false),
            target_installs: Mutex::default(),
        };
        store.migrate()?;
        release_lock(Some(lock));
        Ok(store)
    }

    /// Opens an in-memory SQLite database for tests.
    pub fn open_in_memory() -> Result<Self, QlError> {
        let conn = Connection::open_in_memory().map_err(map_sql_err)?;
        let store = Self {
            conn: Mutex::new(conn),
            database_path: None,
            refresh_in_progress: AtomicBool::new(false),
            target_installs: Mutex::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Reserves one refresh run across daemon, CLI and helper processes.
    pub fn try_refresh_guard(&self) -> Result<Option<RefreshGuard<'_>>, QlError> {
        if self.refresh_in_progress.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        let mut guard = RefreshGuard {
            _file: None,
            in_progress: &self.refresh_in_progress,
        };
        if let Some(path) = &self.database_path {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path.with_extension("refresh.lock"))
                .map_err(refresh_lock_error)?;
            if !file.metadata().map_err(refresh_lock_error)?.is_file() {
                return Err(refresh_lock_error("expected a regular lock file"));
            }
            match file.try_lock() {
                Ok(()) => guard._file = Some(file),
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(error)) => return Err(refresh_lock_error(error)),
            }
        }
        Ok(Some(guard))
    }

    /// Reserves the Apple ID sign-in across processes, or returns `None` while another one runs.
    pub fn try_sign_in_guard(&self) -> Result<Option<SignInGuard>, QlError> {
        let Some(path) = &self.database_path else {
            return Ok(Some(SignInGuard { _file: None }));
        };
        let file = open_private_state_file(&path.with_extension("sign-in.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(SignInGuard { _file: Some(file) })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(state_io_error(error)),
        }
    }

    pub fn reserve_install(&self, target: &str) -> Result<InstallGuard<'_>, QlError> {
        let target = format!(
            "{:x}",
            Sha256::digest(target.to_ascii_lowercase().as_bytes())
        );
        let busy = || {
            QlError::new(
                ErrorCode::DeviceBusy,
                "Another installation is running on this device. Try again when it finishes.",
                true,
            )
        };
        let mut active = self.target_installs.lock().map_err(state_io_error)?;
        if !active.insert(target.clone()) {
            return Err(busy());
        }
        drop(active);
        let mut guard = InstallGuard {
            _file: None,
            target,
            active: &self.target_installs,
        };
        if let Some(path) = &self.database_path {
            let file = open_private_state_file(
                &path.with_extension(format!("install-{}.lock", guard.target)),
            )?;
            match file.try_lock() {
                Ok(()) => guard._file = Some(file),
                Err(std::fs::TryLockError::WouldBlock) => return Err(busy()),
                Err(std::fs::TryLockError::Error(error)) => return Err(state_io_error(error)),
            }
        }
        Ok(guard)
    }

    pub fn set_refresh_failure(
        &self,
        app_id: &str,
        revision: &str,
        status: &str,
        message: &str,
    ) -> Result<bool, QlError> {
        self.lock()?
            .execute(
                "UPDATE managed_apps SET status = ?3, last_error = ?4
                 WHERE id = ?1 AND revision = ?2 AND auto_refresh = 1",
                params![app_id, revision, status, message],
            )
            .map(|count| count > 0)
            .map_err(map_sql_err)
    }

    pub fn resume_account_refresh(&self, apple_id: &str) -> Result<(), QlError> {
        self.lock()?
            .execute(
                "UPDATE managed_apps SET status = 'active', last_error = NULL, revision = LOWER(HEX(RANDOMBLOB(16)))
             WHERE LOWER(apple_id) = LOWER(?1) AND status = 'needs_reauth'",
                params![apple_id],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    fn migrate(&self) -> Result<(), QlError> {
        const SCHEMA_VERSION: i64 = 3;
        let mut conn = self.lock()?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
            .map_err(map_sql_err)?;
        let schema_version = |db: &Connection| {
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .map_err(map_sql_err)
        };
        let version = schema_version(&conn)?;
        if version > SCHEMA_VERSION {
            return Err(state_io_error(
                "state database was created by a newer Quantloadly version",
            ));
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        if let Some(path) = &self.database_path {
            backup_before_migration(&conn, path, version)?;
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let previous = schema_version(&tx)?;
        if previous > SCHEMA_VERSION {
            return Err(state_io_error("database upgraded by another process"));
        }
        if previous == 0 {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS accounts (
                 apple_id TEXT PRIMARY KEY,
                 team_id TEXT,
                 team_name TEXT,
                 is_paid INTEGER NOT NULL DEFAULT 0,
                 anisette_origin TEXT NOT NULL DEFAULT 'mac',
                 cached_app_ids_remaining INTEGER,
                 cached_at TEXT
             );
             CREATE TABLE IF NOT EXISTS managed_apps (
                 id TEXT PRIMARY KEY,
                 device_udid TEXT NOT NULL,
                 apple_id TEXT NOT NULL,
                 team_id TEXT NOT NULL,
                 original_bundle_id TEXT NOT NULL,
                 signed_bundle_id TEXT NOT NULL,
                 app_name TEXT NOT NULL,
                 ipa_storage_path TEXT NOT NULL,
                 recipe_json TEXT NOT NULL,
                 signing_mode TEXT NOT NULL,
                 cert_expires_at TEXT,
                 profile_expires_at TEXT NOT NULL,
                 auto_refresh INTEGER NOT NULL DEFAULT 1,
                 last_refreshed_at TEXT,
                 last_error TEXT,
                 status TEXT NOT NULL DEFAULT 'active'
             );
             CREATE TABLE IF NOT EXISTS settings (
                 key TEXT PRIMARY KEY,
                 value_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS refresh_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 app_id TEXT NOT NULL,
                 ts TEXT NOT NULL,
                 outcome TEXT NOT NULL,
                 message TEXT NOT NULL
             );
             DELETE FROM managed_apps
             WHERE rowid NOT IN (
                 SELECT rowid FROM (
                     SELECT rowid,
                            ROW_NUMBER() OVER (
                                PARTITION BY LOWER(device_udid), LOWER(original_bundle_id)
                                ORDER BY COALESCE(last_refreshed_at, profile_expires_at) DESC
                            ) AS rn
                     FROM managed_apps
                 ) WHERE rn = 1
             );",
            )
            .map_err(map_sql_err)?;
        }
        if previous < 2 {
            tx.execute_batch(
                "ALTER TABLE managed_apps ADD COLUMN revision TEXT NOT NULL DEFAULT '';
                 UPDATE managed_apps SET revision = LOWER(HEX(RANDOMBLOB(16)));
                 CREATE TABLE job_status (
                    id TEXT PRIMARY KEY,
                    updated_at INTEGER NOT NULL,
                    status_json TEXT NOT NULL
                 );",
            )
            .map_err(map_sql_err)?;
        }
        if previous < 3 {
            tx.execute_batch(include_str!("schema_v3.sql"))
                .map_err(map_sql_err)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(map_sql_err)?;
        }
        tx.commit().map_err(map_sql_err)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, QlError> {
        self.conn
            .lock()
            .map_err(|_| QlError::new(ErrorCode::Internal, "sqlite lock poisoned", false))
    }

    pub fn reserve_job_status(&self, id: &str, status: &impl Serialize) -> Result<bool, QlError> {
        let json = serde_json::to_string(status).map_err(state_io_error)?;
        self.lock()?.execute(
            "INSERT INTO job_status (id, updated_at, status_json) VALUES (?1, unixepoch(), ?2)
             ON CONFLICT(id) DO UPDATE SET updated_at = excluded.updated_at, status_json = excluded.status_json
             WHERE job_status.updated_at < unixepoch() - 3600",
            params![id, json],
        ).map(|count| count > 0).map_err(map_sql_err)
    }

    pub fn save_job_status(&self, id: &str, status: &impl Serialize) -> Result<(), QlError> {
        let json = serde_json::to_string(status).map_err(state_io_error)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO job_status (id, updated_at, status_json) VALUES (?1, unixepoch(), ?2)
             ON CONFLICT(id) DO UPDATE SET updated_at = excluded.updated_at, status_json = excluded.status_json",
            params![id, json],
        ).map_err(map_sql_err)?;
        conn.execute(
            "DELETE FROM job_status WHERE updated_at < unixepoch() - 3600 OR
             id IN (SELECT id FROM job_status ORDER BY updated_at DESC, rowid DESC LIMIT -1 OFFSET 128)",
            [],
        ).map_err(map_sql_err)?;
        Ok(())
    }

    pub fn job_status<T: for<'de> Deserialize<'de>>(&self, id: &str) -> Result<Option<T>, QlError> {
        let value: Option<String> = self.lock()?.query_row(
            "SELECT status_json FROM job_status WHERE id = ?1 AND updated_at >= unixepoch() - 3600",
            params![id],
            |row| row.get(0),
        ).optional().map_err(map_sql_err)?;
        value
            .map(|json| serde_json::from_str(&json).map_err(state_io_error))
            .transpose()
    }

    pub fn save_app_settings(
        &self,
        value: &impl Serialize,
        auto_refresh_enabled: bool,
    ) -> Result<(), QlError> {
        let json = serde_json::to_string(value).map_err(state_io_error)?;
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let enabled = previous
            .as_deref()
            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
            .and_then(|value| {
                value
                    .get("auto_refresh_enabled")
                    .and_then(serde_json::Value::as_bool)
            })
            .unwrap_or(true);
        if enabled != auto_refresh_enabled {
            tx.execute(
                "UPDATE managed_apps SET revision = LOWER(HEX(RANDOMBLOB(16)))",
                [],
            )
            .map_err(map_sql_err)?;
        }
        tx.execute(
            "INSERT INTO settings (key, value_json) VALUES ('app_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![json],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)
    }

    pub fn save_profile_if_newer(&self, version: u64, envelope: &[u8]) -> Result<bool, QlError> {
        let value = serde_json::to_string(&(version, envelope)).map_err(state_io_error)?;
        self.lock()?.execute("INSERT INTO settings(key,value_json) VALUES ('protocol_profile',?1)
            ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json
            WHERE CASE
                WHEN json_valid(settings.value_json) = 0 THEN 1
                WHEN json_type(settings.value_json,'$[0]') IS NOT 'integer' THEN 1
                ELSE json_extract(settings.value_json,'$[0]') < json_extract(excluded.value_json,'$[0]')
            END",
            [value]).map(|n| n==1).map_err(map_sql_err)
    }

    /// Forgets the imported protocol profile and its rollback watermark. The
    /// next daemon start uses the compiled-in profile.
    pub fn clear_stored_profile(&self) -> Result<bool, QlError> {
        self.lock()?
            .execute("DELETE FROM settings WHERE key='protocol_profile'", [])
            .map(|n| n == 1)
            .map_err(map_sql_err)
    }

    pub fn set_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<(), QlError> {
        let json = serde_json::to_string(value).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("serialize setting: {e}"),
                false,
            )
        })?;
        let conn = self.lock()?;
        conn.execute(
            &format!("INSERT INTO {} (key, value_json) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json", record_table(key)),
            params![key, json],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn get_setting<T: for<'de> Deserialize<'de>>(
        &self,
        key: &str,
    ) -> Result<Option<T>, QlError> {
        let conn = self.lock()?;
        let sql = match record_table(key) {
            "installations" => "SELECT value_json FROM installations WHERE key = ?1",
            "refresh_retry" => "SELECT value_json FROM refresh_retry WHERE key = ?1",
            _ => "SELECT value_json FROM settings WHERE key = ?1",
        };
        let raw: Option<String> = conn
            .prepare_cached(sql)
            .map_err(map_sql_err)?
            .query_row(params![key], |row| row.get(0))
            .optional()
            .map_err(map_sql_err)?;
        drop(conn);
        match raw {
            Some(s) => serde_json::from_str(&s).map(Some).map_err(|e| {
                QlError::new(
                    ErrorCode::ConfigInvalid,
                    format!(
                        "stored setting '{key}' is incompatible or corrupt ({e}); \
                         it was left untouched for recovery"
                    ),
                    false,
                )
            }),
            None => Ok(None),
        }
    }

    /// Reads, changes and saves a setting as one step, also against other processes. `change` gets
    /// the default value if the stored one is missing or unreadable.
    pub fn update_setting<T, R>(
        &self,
        key: &str,
        change: impl FnOnce(&mut T) -> Result<R, QlError>,
    ) -> Result<R, QlError>
    where
        T: Serialize + for<'de> Deserialize<'de> + Default,
    {
        let table = record_table(key);
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let raw: Option<String> = tx
            .query_row(
                &format!("SELECT value_json FROM {table} WHERE key = ?1"),
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let mut value = raw
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let result = change(&mut value)?;
        let json = serde_json::to_string(&value).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("serialize setting: {e}"),
                false,
            )
        })?;
        tx.execute(
            &format!("INSERT INTO {table} (key, value_json) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json"),
            params![key, json],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(result)
    }

    pub fn delete_setting(&self, key: &str) -> Result<(), QlError> {
        let conn = self.lock()?;
        conn.execute(
            &format!("DELETE FROM {} WHERE key = ?1", record_table(key)),
            params![key],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }
}

// Existing callers use namespaced keys. Only fixed identifiers enter SQL.
fn record_table(key: &str) -> &'static str {
    match key.split_once(':') {
        Some(("install", _)) => "installations",
        Some(("refresh_retry", _)) => "refresh_retry",
        _ => "settings",
    }
}

fn matches_refresh_revision(conn: &Connection, id: &str, revision: &str) -> Result<bool, QlError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM managed_apps WHERE id = ?1 AND revision = ?2 AND auto_refresh = 1)",
        params![id, revision],
        |row| row.get(0),
    ).map_err(map_sql_err)
}

fn managed_app_changed() -> QlError {
    QlError::new(
        ErrorCode::ManagedAppChanged,
        "Auto-Refresh settings changed while the job was running.",
        false,
    )
}

/// Copies a database that holds user data before its schema changes. `VACUUM INTO`
/// reads through the WAL, so the copy includes committed rows that were not yet
/// checkpointed. The migration does not start unless the copy passes `quick_check`.
/// Restore by stopping Quantloadly, replacing `state.db` with the copy and
/// removing `state.db-wal` and `state.db-shm`.
fn backup_before_migration(conn: &Connection, path: &Path, version: i64) -> Result<(), QlError> {
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )
        .map_err(map_sql_err)?;
    if tables == 0 {
        return Ok(());
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state.db");
    let backup = path.with_file_name(format!(
        "{file_name}.schema{version}-{}.bak",
        Utc::now().format("%Y%m%dT%H%M%S%.3fZ")
    ));
    let failed = |error: QlError| {
        let _ = std::fs::remove_file(&backup);
        state_io_error(format!(
            "could not back up the database before upgrading it, so it was left unchanged: {}",
            error.message
        ))
    };
    // An empty private file keeps the copy at mode 0600 regardless of umask.
    open_private_state_file(&backup).map_err(failed)?;
    conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()])
        .map_err(|error| failed(map_sql_err(error)))?;
    let copy = Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| failed(map_sql_err(error)))?;
    let check: String = copy
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|error| failed(map_sql_err(error)))?;
    if check != "ok" {
        return Err(failed(state_io_error(format!("backup check: {check}"))));
    }
    prune_migration_backups(path, file_name);
    Ok(())
}

/// A migration that keeps failing would otherwise add a copy on every launch.
const KEPT_MIGRATION_BACKUPS: usize = 3;

fn prune_migration_backups(path: &Path, file_name: &str) {
    let Some(dir) = path.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{file_name}.schema");
    let mut backups: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
        .collect();
    // The UTC timestamp after the schema number sorts chronologically.
    backups.sort_by(|a, b| a.rsplit('-').next().cmp(&b.rsplit('-').next()));
    let excess = backups.len().saturating_sub(KEPT_MIGRATION_BACKUPS);
    for name in &backups[..excess] {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

fn open_private_state_file(path: &Path) -> Result<std::fs::File, QlError> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(state_io_error)?;
    if !file.metadata().map_err(state_io_error)?.is_file() {
        return Err(state_io_error(
            "state database and lock paths must be regular files",
        ));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(state_io_error)?;
    Ok(file)
}

#[cfg(all(debug_assertions, feature = "test-support"))]
static TEST_SUPPORT_DIR: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Keeps the user's own vault and saved apps out of reach for the rest of this test process.
#[cfg(all(debug_assertions, feature = "test-support"))]
pub fn use_test_support_dir(dir: &Path) {
    *TEST_SUPPORT_DIR
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir.to_owned());
}

pub fn app_support_dir() -> Result<PathBuf, QlError> {
    #[cfg(all(debug_assertions, feature = "test-support"))]
    if let Some(dir) = TEST_SUPPORT_DIR
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return Ok(dir);
    }
    let home = std::env::var_os("HOME")
        .filter(|home| Path::new(home).is_absolute())
        .ok_or_else(|| state_io_error("an absolute HOME is required"))?;
    Ok(PathBuf::from(home).join("Library/Application Support/Quantloadly"))
}

fn state_io_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(ErrorCode::Internal, format!("Local state: {error}"), false)
}

fn refresh_lock_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("Auto-Refresh lock: {error}"),
        true,
    )
}

fn map_sql_err(e: rusqlite::Error) -> QlError {
    QlError::new(ErrorCode::Internal, format!("sqlite error: {e}"), false)
}

fn parse_managed_app_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ManagedAppRecord> {
    let parse_date = |index| -> rusqlite::Result<Option<DateTime<Utc>>> {
        row.get::<_, Option<String>>(index)?
            .map(|value| {
                DateTime::parse_from_rfc3339(&value)
                    .map(|date| date.with_timezone(&Utc))
                    .map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            index,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })
            })
            .transpose()
    };
    let profile_expires_at = parse_date(11)?.ok_or(rusqlite::Error::InvalidColumnType(
        11,
        "profile_expires_at".to_owned(),
        rusqlite::types::Type::Null,
    ))?;
    Ok(ManagedAppRecord {
        id: row.get(0)?,
        device_udid: row.get(1)?,
        apple_id: row.get(2)?,
        team_id: row.get(3)?,
        original_bundle_id: row.get(4)?,
        signed_bundle_id: row.get(5)?,
        app_name: row.get(6)?,
        ipa_storage_path: row.get(7)?,
        recipe_json: row.get(8)?,
        signing_mode: row.get(9)?,
        cert_expires_at: parse_date(10)?,
        profile_expires_at,
        auto_refresh: row.get::<_, i64>(12)? != 0,
        last_refreshed_at: parse_date(13)?,
        last_error: row.get(14)?,
        status: row.get(15)?,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
