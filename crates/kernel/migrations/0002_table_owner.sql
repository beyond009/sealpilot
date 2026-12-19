-- The ownership map: app tables an official plugin adopted in place (RFC 0001 §11). The data does not move; the
-- kernel lets only the owner's SQL read and write the table, and never drops it on uninstall.
CREATE TABLE IF NOT EXISTS kernel_table_owner (
    name       TEXT    PRIMARY KEY,
    plugin     TEXT    NOT NULL,
    adopted_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS kernel_table_owner_by_plugin ON kernel_table_owner (plugin);
