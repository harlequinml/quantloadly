use super::*;

impl StateStore {
    /// Turning Auto-Refresh on also clears an earlier `fatal_error`, so the
    /// scheduler tries the app again with its saved inputs.
    pub fn set_managed_app_auto_refresh(&self, id: &str, enabled: bool) -> Result<(), QlError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        if enabled {
            tx.execute(
                "DELETE FROM refresh_retry WHERE key = ?2 AND EXISTS(
                     SELECT 1 FROM managed_apps
                     WHERE id = ?1 AND auto_refresh = 0 AND status = 'fatal_error')",
                params![id, format!("refresh_retry:{id}")],
            )
            .map_err(map_sql_err)?;
        }
        let changed = tx
            .execute(
                "UPDATE managed_apps SET auto_refresh = ?1, revision = LOWER(HEX(RANDOMBLOB(16))),
                 last_error = CASE WHEN ?1 = 1 AND status = 'fatal_error' THEN NULL ELSE last_error END,
                 status = CASE WHEN ?1 = 1 AND status = 'fatal_error' THEN 'active' ELSE status END
             WHERE id = ?2 AND auto_refresh != ?1 AND status != 'replaced'",
                params![i64::from(enabled), id],
            )
            .map_err(map_sql_err)?;
        if changed == 0
            && !tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM managed_apps WHERE id=?1 AND auto_refresh=?2)",
                    params![id, i64::from(enabled)],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(map_sql_err)?
        {
            return Err(managed_app_changed());
        }
        tx.commit().map_err(map_sql_err)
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
                "INSERT OR IGNORE INTO installations(key,value_json) VALUES (?1,?2)",
                params![
                    installs::key(&app.device_udid, &app.signed_bundle_id),
                    serde_json::to_string(&from_managed(app)).map_err(state_io_error)?
                ],
            )
            .map_err(map_sql_err)?;
        }
        tx.execute(
            "DELETE FROM refresh_retry WHERE key = ?1",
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
                "INSERT INTO refresh_retry (key, value_json)
             SELECT ?3, ?4 FROM managed_apps WHERE id = ?1 AND revision = ?2 AND auto_refresh = 1
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
                params![id, revision, format!("refresh_retry:{id}"), json],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn upsert_managed_app(&self, app: &ManagedAppRecord) -> Result<(), QlError> {
        self.publish_managed_app(app).map(|_| ())
    }

    /// Replaces the conflicting records and returns them for post-commit file cleanup.
    pub fn publish_managed_app(
        &self,
        app: &ManagedAppRecord,
    ) -> Result<Vec<ManagedAppRecord>, QlError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let previous = write_managed_app(&tx, app)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(previous)
    }

    /// Saves a refresh that is already installed on the device. The user may have
    /// flipped an Auto-Refresh switch after the last revision check, which must not
    /// discard the new signing dates. The current per-app switch is kept. A record
    /// that was removed or got another source since `before` was read is refused.
    pub fn publish_installed_refresh(
        &self,
        app: &ManagedAppRecord,
        before: &ManagedAppRecord,
    ) -> Result<Vec<ManagedAppRecord>, QlError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let current = tx
            .query_row(
                "SELECT id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                        app_name, ipa_storage_path, recipe_json, signing_mode, cert_expires_at,
                        profile_expires_at, auto_refresh, last_refreshed_at, last_error, status
                 FROM managed_apps WHERE id = ?1",
                params![before.id],
                parse_managed_app_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .filter(|current| {
                current.status != "replaced"
                    && *current
                        == ManagedAppRecord {
                            auto_refresh: current.auto_refresh,
                            status: current.status.clone(),
                            last_error: current.last_error.clone(),
                            ..before.clone()
                        }
            })
            .ok_or_else(managed_app_changed)?;
        let saved = ManagedAppRecord {
            auto_refresh: current.auto_refresh,
            ..app.clone()
        };
        let previous = write_managed_app(&tx, &saved)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(previous)
    }

    pub fn list_managed_apps(&self) -> Result<Vec<ManagedAppRecord>, QlError> {
        self.query_apps(false, true)
    }

    pub fn refresh_candidates(&self) -> Result<Vec<ManagedAppRecord>, QlError> {
        self.query_apps(true, true)
    }

    /// Menu snapshots never read or transmit saved patch recipes.
    pub fn menu_apps(&self) -> Result<Vec<ManagedAppRecord>, QlError> {
        self.query_apps(false, false)
    }

    fn query_apps(
        &self,
        refresh_only: bool,
        include_recipe: bool,
    ) -> Result<Vec<ManagedAppRecord>, QlError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                        app_name, ipa_storage_path, CASE WHEN ?2 THEN recipe_json ELSE '' END,
                        signing_mode, cert_expires_at,
                        profile_expires_at, auto_refresh, last_refreshed_at, last_error, status
                 FROM managed_apps WHERE NOT ?1 OR (auto_refresh != 0 AND status = 'active')
                 ORDER BY profile_expires_at ASC",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map([refresh_only, include_recipe], parse_managed_app_row)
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
}

/// Writes `app` in place of every record for the same installation and returns the replaced ones.
fn write_managed_app(
    tx: &rusqlite::Transaction<'_>,
    app: &ManagedAppRecord,
) -> Result<Vec<ManagedAppRecord>, QlError> {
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
                "DELETE FROM refresh_retry WHERE key = ?1",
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
        "DELETE FROM refresh_retry WHERE key = ?1",
        params![format!("refresh_retry:{}", app.id)],
    )
    .map_err(map_sql_err)?;
    Ok(previous)
}
