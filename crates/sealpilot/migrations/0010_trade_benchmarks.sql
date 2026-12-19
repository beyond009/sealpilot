-- Random-entry benchmark of the trial scorecard: per trade, the mean return before fees of random
-- entries near it in the same direction held as long (NULL: no prices for it). Worked out once.
CREATE TABLE trade_benchmarks (
    account_id INTEGER NOT NULL,
    trip_key TEXT NOT NULL,
    control REAL,
    bar_ms INTEGER NOT NULL,
    note TEXT,
    computed_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, trip_key)
);

-- Public OKX candles read for it, kept only while trades still wait for them.
CREATE TABLE candle_cache (
    inst TEXT NOT NULL,
    bar_ms INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    open REAL NOT NULL,
    high REAL NOT NULL,
    low REAL NOT NULL,
    close REAL NOT NULL,
    PRIMARY KEY (inst, bar_ms, ts)
);
