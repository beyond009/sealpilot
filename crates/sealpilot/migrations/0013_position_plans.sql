-- The plan the user wrote for a position while it was open: why in, where the stop and the target
-- are. Keyed like trip_stop_cover (the live position's open time); the trades page matches it to
-- the closed trade the same way.
CREATE TABLE position_plans (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    inst       TEXT NOT NULL,
    base       TEXT NOT NULL,
    dir        TEXT NOT NULL,
    opened_ms  INTEGER NOT NULL,
    reason     TEXT NOT NULL DEFAULT '',
    stop       REAL,
    target     REAL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, base, dir, opened_ms)
);
