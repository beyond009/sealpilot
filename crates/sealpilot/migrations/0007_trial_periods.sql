-- Trial periods (a scorecard of rules kept and edge shown). The metrics are computed from the trades
-- on demand; only a finished period keeps its final scorecard.
CREATE TABLE trial_periods (
    id            INTEGER PRIMARY KEY,
    -- JSON array of account ids; [] = all accounts.
    account_ids   TEXT NOT NULL DEFAULT '[]',
    start_ms      INTEGER NOT NULL,
    end_ms        INTEGER NOT NULL,
    target_trades INTEGER NOT NULL,
    settings      TEXT NOT NULL,
    -- 'active' or 'ended'.
    status        TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    ended_at      INTEGER,
    -- The scorecard when it ended (JSON).
    final_card    TEXT
);
-- At most one period runs at a time.
CREATE UNIQUE INDEX trial_periods_one_active ON trial_periods (status) WHERE status = 'active';
