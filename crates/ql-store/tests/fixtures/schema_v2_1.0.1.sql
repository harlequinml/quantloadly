-- Schema created by the released Quantloadly 1.0.0 and 1.0.1 (user_version 2),
-- copied from the v1.0.1 tag of crates/ql-store/src/lib.rs.
CREATE TABLE accounts (
    apple_id TEXT PRIMARY KEY,
    team_id TEXT,
    team_name TEXT,
    is_paid INTEGER NOT NULL DEFAULT 0,
    anisette_origin TEXT NOT NULL DEFAULT 'mac',
    cached_app_ids_remaining INTEGER,
    cached_at TEXT
);
CREATE TABLE managed_apps (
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
CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);
CREATE TABLE refresh_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    app_id TEXT NOT NULL,
    ts TEXT NOT NULL,
    outcome TEXT NOT NULL,
    message TEXT NOT NULL
);
ALTER TABLE managed_apps ADD COLUMN revision TEXT NOT NULL DEFAULT '';
CREATE TABLE job_status (
    id TEXT PRIMARY KEY,
    updated_at INTEGER NOT NULL,
    status_json TEXT NOT NULL
);
PRAGMA user_version = 2;
