-- What the monitor saw of each position's stops, written when the position closes: when it first
-- saw the position and when stops first covered all of it. The trial scorecard's stop timing.
CREATE TABLE trip_stop_cover (
    account_id INTEGER NOT NULL,
    inst TEXT NOT NULL,
    base TEXT NOT NULL,
    dir TEXT NOT NULL,
    opened_ms INTEGER NOT NULL,
    first_seen INTEGER NOT NULL,
    first_full_ms INTEGER,
    closed_ms INTEGER NOT NULL,
    PRIMARY KEY (account_id, inst, dir, opened_ms)
);
