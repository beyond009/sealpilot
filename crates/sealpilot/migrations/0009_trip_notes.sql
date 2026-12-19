-- What the user wrote about a closed trade: a note, tags, and whether it went to plan.
-- Keyed by the trade's key, which stays the same when trades are rebuilt from fills.
CREATE TABLE trip_notes (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    trip_key   TEXT NOT NULL,
    note       TEXT NOT NULL DEFAULT '',
    tags       TEXT NOT NULL DEFAULT '[]',
    -- 1 = followed the plan, 0 = did not, NULL = not said.
    plan       INTEGER,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, trip_key)
);
