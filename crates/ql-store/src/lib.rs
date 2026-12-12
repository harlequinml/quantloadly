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

mod installs;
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

impl Drop for RefreshGuard<'_> {
    fn drop(&mut self) {
        self._file = None;
        self.in_progress.store(false, Ordering::Release);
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
        self._file = None;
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
        const SCHEMA_VERSION: i64 = 2;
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
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let previous = schema_version(&tx)?;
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

    pub fn upsert_account(&self, acct: &AccountRecord) -> Result<(), QlError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO accounts (apple_id, team_id, team_name, is_paid, anisette_origin, cached_app_ids_remaining, cached_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(apple_id) DO UPDATE SET
               team_id = excluded.team_id,
               team_name = excluded.team_name,
               is_paid = excluded.is_paid,
               anisette_origin = excluded.anisette_origin,
               cached_app_ids_remaining = excluded.cached_app_ids_remaining,
               cached_at = excluded.cached_at",
            params![
                acct.apple_id,
                acct.team_id,
                acct.team_name,
                i64::from(acct.is_paid),
                acct.anisette_origin,
                acct.cached_app_ids_remaining,
                acct.cached_at.map(|d| d.to_rfc3339()),
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_accounts(&self) -> Result<Vec<AccountRecord>, QlError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT apple_id, team_id, team_name, is_paid, anisette_origin, cached_app_ids_remaining, cached_at
                 FROM accounts ORDER BY apple_id",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                let cached_at_raw: Option<String> = row.get(6)?;
                let cached_at = cached_at_raw
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|d| d.with_timezone(&Utc));
                Ok(AccountRecord {
                    apple_id: row.get(0)?,
                    team_id: row.get(1)?,
                    team_name: row.get(2)?,
                    is_paid: row.get::<_, i64>(3)? != 0,
                    anisette_origin: row.get(4)?,
                    cached_app_ids_remaining: row.get(5)?,
                    cached_at,
                })
            })
            .map_err(map_sql_err)?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_account(&self, apple_id: &str) -> Result<(), QlError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM accounts WHERE apple_id = ?1",
            params![apple_id],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn set_managed_app_auto_refresh(&self, id: &str, enabled: bool) -> Result<(), QlError> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE managed_apps SET auto_refresh = ?1, revision = LOWER(HEX(RANDOMBLOB(16)))
             WHERE id = ?2 AND auto_refresh != ?1 AND status != 'replaced'",
                params![i64::from(enabled), id],
            )
            .map_err(map_sql_err)?;
        if changed == 0
            && !conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM managed_apps WHERE id=?1 AND auto_refresh=?2)",
                    params![id, i64::from(enabled)],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(map_sql_err)?
        {
            return Err(managed_app_changed());
        }
        Ok(())
    }

    pub fn delete_managed_app(&self, id: &str) -> Result<(), QlError> {
        self.take_managed_app(id).map(|_| ())
    }

    pub fn take_managed_app(&self, id: &str) -> Result<Option<ManagedAppRecord>, QlError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let record = tx
            .query_row(
                "DELETE FROM managed_apps WHERE id = ?1
             RETURNING id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                       app_name, ipa_storage_path, recipe_json, signing_mode, cert_expires_at,
                       profile_expires_at, auto_refresh, last_refreshed_at, last_error, status",
                params![id],
                parse_managed_app_row,
            )
            .optional()
            .map_err(map_sql_err)?;
        // A legacy database may have only the managed record. Removing its
        // cached inputs must not forget a custom signing identity.
        if let Some(app) = &record {
            tx.execute(
                "INSERT OR IGNORE INTO settings(key,value_json) VALUES (?1,?2)",
                params![
                    installs::key(&app.device_udid, &app.signed_bundle_id),
                    serde_json::to_string(&from_managed(app)).map_err(state_io_error)?
                ],
            )
            .map_err(map_sql_err)?;
        }
        tx.execute(
            "DELETE FROM settings WHERE key = ?1",
            params![format!("refresh_retry:{id}")],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(record)
    }

    pub fn save_refresh_retry_if_current(
        &self,
        id: &str,
        revision: &str,
        retry: &impl Serialize,
    ) -> Result<(), QlError> {
        let json = serde_json::to_string(retry).map_err(state_io_error)?;
        self.lock()?
            .execute(
                "INSERT INTO settings (key, value_json)
             SELECT ?3, ?4 FROM managed_apps WHERE id = ?1 AND revision = ?2 AND auto_refresh = 1
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
                params![id, revision, format!("refresh_retry:{id}"), json],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn upsert_managed_app(&self, app: &ManagedAppRecord) -> Result<(), QlError> {
        self.publish_managed_app(app, None).map(|_| ())
    }

    /// Replaces the conflicting records and returns them for post-commit file cleanup.
    pub fn publish_managed_app(
        &self,
        app: &ManagedAppRecord,
        expected_revision: Option<&str>,
    ) -> Result<Vec<ManagedAppRecord>, QlError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        if let Some(revision) = expected_revision
            && !matches_refresh_revision(&tx, &app.id, revision)?
        {
            return Err(managed_app_changed());
        }
        let previous = {
            let mut rows = tx.prepare(
                "SELECT id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                        app_name, ipa_storage_path, recipe_json, signing_mode, cert_expires_at,
                        profile_expires_at, auto_refresh, last_refreshed_at, last_error, status
                 FROM managed_apps WHERE id = ?1 OR
                   (LOWER(device_udid) = LOWER(?2) AND
                     (LOWER(signed_bundle_id) = LOWER(?3) OR LOWER(original_bundle_id) = LOWER(?4)))",
            ).map_err(map_sql_err)?;
            let args = params![
                app.id,
                app.device_udid,
                app.signed_bundle_id,
                app.original_bundle_id
            ];
            rows.query_map(args, parse_managed_app_row)
                .map_err(map_sql_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sql_err)?
        };
        for old in &previous {
            if old.id != app.id {
                tx.execute("DELETE FROM managed_apps WHERE id = ?1", params![old.id])
                    .map_err(map_sql_err)?;
                tx.execute(
                    "DELETE FROM settings WHERE key = ?1",
                    params![format!("refresh_retry:{}", old.id)],
                )
                .map_err(map_sql_err)?;
            }
        }
        tx.execute(
            "INSERT INTO managed_apps (
                id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                app_name, ipa_storage_path, recipe_json, signing_mode, cert_expires_at,
                profile_expires_at, auto_refresh, last_refreshed_at, last_error, status, revision
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, LOWER(HEX(RANDOMBLOB(16))))
             ON CONFLICT(id) DO UPDATE SET
                device_udid = excluded.device_udid,
                apple_id = excluded.apple_id,
                team_id = excluded.team_id,
                original_bundle_id = excluded.original_bundle_id,
                signing_mode = excluded.signing_mode,
                signed_bundle_id = excluded.signed_bundle_id,
                app_name = excluded.app_name,
                ipa_storage_path = excluded.ipa_storage_path,
                recipe_json = excluded.recipe_json,
                cert_expires_at = excluded.cert_expires_at,
                profile_expires_at = excluded.profile_expires_at,
                auto_refresh = excluded.auto_refresh,
                last_refreshed_at = excluded.last_refreshed_at,
                last_error = excluded.last_error,
                status = excluded.status,
                revision = excluded.revision",
            params![
                app.id,
                app.device_udid,
                app.apple_id,
                app.team_id,
                app.original_bundle_id,
                app.signed_bundle_id,
                app.app_name,
                app.ipa_storage_path,
                app.recipe_json,
                app.signing_mode,
                app.cert_expires_at.map(|d| d.to_rfc3339()),
                app.profile_expires_at.to_rfc3339(),
                i64::from(app.auto_refresh),
                app.last_refreshed_at.map(|d| d.to_rfc3339()),
                app.last_error,
                app.status,
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM settings WHERE key = ?1",
            params![format!("refresh_retry:{}", app.id)],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(previous)
    }

    pub fn list_managed_apps(&self) -> Result<Vec<ManagedAppRecord>, QlError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                        app_name, ipa_storage_path, recipe_json, signing_mode, cert_expires_at,
                        profile_expires_at, auto_refresh, last_refreshed_at, last_error, status
                 FROM managed_apps ORDER BY profile_expires_at ASC",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map([], parse_managed_app_row)
            .map_err(map_sql_err)?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql_err)?);
        }
        Ok(out)
    }

    pub fn managed_app(&self, id: &str) -> Result<Option<ManagedAppRecord>, QlError> {
        self.managed_app_version(id)
            .map(|row| row.map(|(app, _)| app))
    }

    pub fn managed_app_version(
        &self,
        id: &str,
    ) -> Result<Option<(ManagedAppRecord, String)>, QlError> {
        self.lock()?.query_row(
            "SELECT id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                    app_name, ipa_storage_path, recipe_json, signing_mode, cert_expires_at,
                    profile_expires_at, auto_refresh, last_refreshed_at, last_error, status, revision
             FROM managed_apps WHERE id = ?1",
            params![id],
            |row| Ok((parse_managed_app_row(row)?, row.get(16)?)),
        )
        .optional()
        .map_err(map_sql_err)
    }

    pub fn check_refresh_revision(&self, id: &str, revision: &str) -> Result<(), QlError> {
        let connection = self.lock()?;
        if !matches_refresh_revision(&connection, id, revision)? {
            return Err(managed_app_changed());
        }
        Ok(())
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
            "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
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
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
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

    pub fn delete_setting(&self, key: &str) -> Result<(), QlError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM settings WHERE key = ?1", params![key])
            .map_err(map_sql_err)?;
        Ok(())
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

pub fn app_support_dir() -> Result<PathBuf, QlError> {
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
mod tests {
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
}
