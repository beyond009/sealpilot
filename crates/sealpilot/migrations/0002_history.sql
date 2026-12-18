-- Fills from the exchanges' APIs and history files; one row per exchange trade id.
CREATE TABLE fills (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    inst       TEXT NOT NULL,
    trade_id   TEXT NOT NULL,
    ts         INTEGER NOT NULL,
    side       TEXT NOT NULL,
    pos_side   TEXT NOT NULL,
    px         REAL NOT NULL,
    qty        REAL NOT NULL,
    fee        REAL NOT NULL,
    realized   REAL NOT NULL,
    maker      INTEGER NOT NULL,
    order_id   TEXT NOT NULL,
    PRIMARY KEY (account_id, inst, trade_id)
);
CREATE INDEX fills_account_ts ON fills (account_id, ts);

-- Funding and liquidation fees. API rows carry milliseconds, file rows only seconds: unique per second.
CREATE TABLE income (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    ts         INTEGER NOT NULL,
    ts_sec     INTEGER NOT NULL,
    kind       TEXT NOT NULL,
    inst       TEXT NOT NULL,
    amount     REAL NOT NULL,
    tx_id      TEXT NOT NULL,
    PRIMARY KEY (account_id, kind, inst, tx_id, ts_sec)
);

-- Closed round trips (rebuilt from fills, or OKX's own position history). `data` is the full trade as JSON.
CREATE TABLE trips (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    key        TEXT NOT NULL,
    source     TEXT NOT NULL,
    opened_ms  INTEGER NOT NULL,
    closed_ms  INTEGER NOT NULL,
    net        REAL NOT NULL,
    data       TEXT NOT NULL,
    PRIMARY KEY (account_id, key)
);
CREATE INDEX trips_closed ON trips (closed_ms);

-- Binance asynchronous history downloads. Each request is recorded before waiting for the file, so a restart
-- picks up the same download instead of asking Binance again (the requests are limited per month).
CREATE TABLE history_jobs (
    id           INTEGER PRIMARY KEY,
    account_id   INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    start_ms     INTEGER NOT NULL,
    end_ms       INTEGER NOT NULL,
    download_id  TEXT,
    status       TEXT NOT NULL,
    rows         INTEGER,
    message      TEXT,
    requested_at INTEGER NOT NULL
);

ALTER TABLE accounts ADD COLUMN sync_error TEXT;
ALTER TABLE accounts ADD COLUMN income_cursor INTEGER;
