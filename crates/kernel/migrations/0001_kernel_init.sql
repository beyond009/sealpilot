-- Kernel tables. Tracked in kernel_schema_migrations, apart from the app's _sqlx_migrations.

CREATE TABLE IF NOT EXISTS kernel_event_log (
    seq     INTEGER PRIMARY KEY AUTOINCREMENT,
    ts      INTEGER NOT NULL,
    type    TEXT    NOT NULL,
    version INTEGER NOT NULL,
    payload TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS kernel_event_log_by_type ON kernel_event_log (type, version, seq);

-- type is `name@version`.
CREATE TABLE IF NOT EXISTS kernel_event_cursor (
    plugin TEXT    NOT NULL,
    type   TEXT    NOT NULL,
    seq    INTEGER NOT NULL,
    PRIMARY KEY (plugin, type)
);

-- No payloads, ever: who, what permission, allowed or not.
CREATE TABLE IF NOT EXISTS kernel_audit (
    ts         INTEGER NOT NULL,
    plugin     TEXT    NOT NULL,
    permission TEXT    NOT NULL,
    ok         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS kernel_audit_by_plugin ON kernel_audit (plugin, ts);

CREATE TABLE IF NOT EXISTS kernel_plugin_migrations (
    plugin     TEXT    NOT NULL,
    version    INTEGER NOT NULL,
    checksum   TEXT    NOT NULL,
    applied_at INTEGER NOT NULL,
    PRIMARY KEY (plugin, version)
);

CREATE TABLE IF NOT EXISTS kernel_kv (
    plugin     TEXT    NOT NULL,
    key        TEXT    NOT NULL,
    value      TEXT    NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (plugin, key)
);

CREATE TABLE IF NOT EXISTS kernel_plugin_state (
    plugin     TEXT    PRIMARY KEY,
    enabled    INTEGER NOT NULL,
    config     TEXT    NOT NULL DEFAULT '{}',
    updated_at INTEGER NOT NULL
);

-- Only the SHA-256 of the token is stored.
CREATE TABLE IF NOT EXISTS kernel_hook_token (
    plugin       TEXT    PRIMARY KEY,
    token_sha256 TEXT    NOT NULL,
    created_at   INTEGER NOT NULL
);
