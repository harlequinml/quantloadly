-- Keep the original JSON, including unreadable records, for recovery.
CREATE TABLE installations (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    device TEXT COLLATE NOCASE GENERATED ALWAYS AS
        (CASE WHEN json_valid(value_json) THEN json_extract(value_json, '$.device_udid') END),
    original TEXT COLLATE NOCASE GENERATED ALWAYS AS
        (CASE WHEN json_valid(value_json) THEN json_extract(value_json, '$.original_bundle_id') END),
    signed TEXT COLLATE NOCASE GENERATED ALWAYS AS
        (CASE WHEN json_valid(value_json) THEN json_extract(value_json, '$.signed_bundle_id') END)
);
CREATE INDEX installation_source ON installations(device, original);
CREATE INDEX installation_target ON installations(device, signed);
CREATE TABLE refresh_retry (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);
INSERT INTO installations(key,value_json) SELECT key,value_json FROM settings WHERE key GLOB 'install:*';
INSERT INTO refresh_retry SELECT key,value_json FROM settings WHERE key GLOB 'refresh_retry:*';
DELETE FROM settings WHERE key GLOB 'install:*' OR key GLOB 'refresh_retry:*';
