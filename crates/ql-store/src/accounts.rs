use super::*;

impl StateStore {
    pub fn upsert_account(&self, acct: &AccountRecord) -> Result<(), QlError> {
        let normalized_id = acct.apple_id.trim().to_ascii_lowercase();
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM accounts WHERE LOWER(apple_id) = LOWER(?1) AND apple_id != ?1",
            params![normalized_id],
        )
        .map_err(map_sql_err)?;
        tx.execute(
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
                normalized_id,
                acct.team_id,
                acct.team_name,
                i64::from(acct.is_paid),
                acct.anisette_origin,
                acct.cached_app_ids_remaining,
                acct.cached_at.map(|d| d.to_rfc3339()),
            ],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_accounts(&self) -> Result<Vec<AccountRecord>, QlError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare_cached(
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
            "DELETE FROM accounts WHERE LOWER(apple_id) = LOWER(?1)",
            params![apple_id.trim()],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }
}
