//! Lightweight installation identities survive removing a refresh cache.

use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Installation {
    pub device_udid: String,
    pub original_bundle_id: String,
    pub signed_bundle_id: String,
    pub team_id: Option<String>,
    pub extensions: BTreeMap<String, String>,
    pub version: String,
    pub pending: bool,
}

pub(super) fn key(device: &str, signed: &str) -> String {
    format!(
        "install:{}:{}",
        device.to_ascii_lowercase(),
        signed.to_ascii_lowercase()
    )
}

#[derive(Serialize)]
pub struct HistoryEntry {
    id: i64,
    pub ts: String,
    pub outcome: String,
    pub message: String,
}

pub fn from_managed(app: &ManagedAppRecord) -> Installation {
    let extensions = serde_json::from_str::<serde_json::Value>(&app.recipe_json)
        .ok()
        .and_then(|v| serde_json::from_value(v["extension_ids"].clone()).ok())
        .unwrap_or_default();
    Installation {
        device_udid: app.device_udid.clone(),
        original_bundle_id: app.original_bundle_id.clone(),
        signed_bundle_id: app.signed_bundle_id.clone(),
        team_id: Some(app.team_id.clone()),
        extensions,
        version: String::new(),
        pending: false,
    }
}

impl ManagedAppRecord {
    pub fn expires_at(&self) -> DateTime<Utc> {
        self.cert_expires_at
            .map_or(self.profile_expires_at, |cert| {
                cert.min(self.profile_expires_at)
            })
    }
}

impl StateStore {
    pub fn installations(&self) -> Result<Vec<Installation>, QlError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare_cached("SELECT value_json FROM installations")
            .map_err(map_sql_err)?;
        stmt.query_map([], |row| row.get::<_, String>(0))
            .map_err(map_sql_err)?
            .filter_map(|value| match value {
                Ok(json) => serde_json::from_str(&json).ok().map(Ok),
                Err(err) => Some(Err(map_sql_err(err))),
            })
            .collect()
    }

    pub fn matching_installations(
        &self,
        device: &str,
        source: &str,
    ) -> Result<Vec<Installation>, QlError> {
        let conn = self.lock()?;
        // Fail closed if an unreadable identity on this device might
        // otherwise cause us to register a replacement App ID.
        let mut stmt = conn
            .prepare_cached(
                "SELECT value_json FROM installations
            WHERE (device=?1 AND (original=?2 OR signed=?2 OR original IS NULL OR signed IS NULL))
            OR (device IS NULL AND instr(key, ?3)=1)",
            )
            .map_err(map_sql_err)?;
        stmt.query_map(params![device, source, key(device, "")], |row| {
            row.get::<_, String>(0)
        })
        .map_err(map_sql_err)?
        .map(|value| serde_json::from_str(&value.map_err(map_sql_err)?).map_err(state_io_error))
        .collect()
    }

    pub fn install_pending(&self, app: &ManagedAppRecord) -> Result<bool, QlError> {
        match self.get_setting::<Installation>(&key(&app.device_udid, &app.signed_bundle_id)) {
            Ok(value) => Ok(value.is_some_and(|i| i.pending)),
            // Keep the damaged record and prevent refresh until it is recovered.
            Err(err) if err.code == ErrorCode::ConfigInvalid => Ok(true),
            Err(err) => Err(err),
        }
    }

    // The device lock is held until either commit or rollback. A process crash
    // leaves pending=true, which blocks automatic AND forced refresh.
    pub fn begin_install(&self, install: &Installation) -> Result<Option<Installation>, QlError> {
        let k = key(&install.device_udid, &install.signed_bundle_id);
        let previous = self.get_setting(&k)?;
        let mut pending = install.clone();
        pending.pending = true;
        self.set_setting(&k, &pending)?;
        Ok(previous)
    }

    pub fn rollback_install(
        &self,
        install: &Installation,
        previous: Option<&Installation>,
    ) -> Result<(), QlError> {
        let k = key(&install.device_udid, &install.signed_bundle_id);
        match previous {
            Some(old) => self.set_setting(&k, old),
            None => self.delete_setting(&k),
        }
    }

    pub fn commit_install(&self, install: &Installation, managed: bool) -> Result<(), QlError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        if !managed {
            tx.execute("UPDATE managed_apps SET auto_refresh=0, status='replaced',
                revision=LOWER(HEX(RANDOMBLOB(16))), last_error='Installed a replacement. Reinstall with Auto-Refresh to use the new source.'
                WHERE LOWER(device_udid)=LOWER(?1) AND LOWER(signed_bundle_id)=LOWER(?2)",
                params![install.device_udid,install.signed_bundle_id]).map_err(map_sql_err)?;
        }
        let mut saved = install.clone();
        saved.pending = false;
        tx.execute(
            "INSERT OR REPLACE INTO installations(key,value_json) VALUES (?1,?2)",
            params![
                key(&install.device_udid, &install.signed_bundle_id),
                serde_json::to_string(&saved).map_err(state_io_error)?
            ],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)
    }

    pub fn append_history(
        &self,
        app_id: &str,
        outcome: &str,
        message: &str,
    ) -> Result<(), QlError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO refresh_history(app_id,ts,outcome,message) VALUES (?1,?2,?3,?4)",
            params![
                app_id,
                Utc::now().to_rfc3339(),
                outcome,
                message.chars().take(300).collect::<String>()
            ],
        )
        .map_err(map_sql_err)?;
        conn.execute("DELETE FROM refresh_history WHERE id NOT IN (SELECT id FROM refresh_history ORDER BY id DESC LIMIT 100)",[]).map_err(map_sql_err)?;
        Ok(())
    }

    pub fn history(&self) -> Result<Vec<HistoryEntry>, QlError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT id,ts,outcome,message FROM refresh_history ORDER BY id DESC LIMIT 100",
            )
            .map_err(map_sql_err)?;
        stmt.query_map([], |r| {
            Ok(HistoryEntry {
                id: r.get(0)?,
                ts: r.get(1)?,
                outcome: r.get(2)?,
                message: r.get(3)?,
            })
        })
        .map_err(map_sql_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sql_err)
    }
}
