CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- One admin account; the password is an argon2 hash.
CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    password_hash TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);

-- Session tokens are stored as SHA-256 hashes; the cookie holds the token itself.
CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);

-- Exchange accounts. `secret` is the AES-GCM sealed JSON of the key material.
CREATE TABLE accounts (
    id            INTEGER PRIMARY KEY,
    exchange      TEXT NOT NULL,
    label         TEXT NOT NULL,
    account_kind  TEXT NOT NULL,
    ip_restricted INTEGER,
    secret        TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    last_sync_at  INTEGER
);

-- Notification channels. `secret` is the sealed channel config (tokens, webhook URLs).
CREATE TABLE channels (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,
    label      TEXT NOT NULL,
    enabled    INTEGER NOT NULL DEFAULT 1,
    secret     TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
