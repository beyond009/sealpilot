-- "前车之鉴": for each new position, the most similar past trades and how they went. One row per
-- position (pos_key = account|inst|dir|opened_ms); `sent` says whether a note was pushed.
CREATE TABLE ai_precedents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    pos_key TEXT NOT NULL UNIQUE,
    account_id INTEGER NOT NULL,
    base TEXT NOT NULL,
    dir TEXT NOT NULL,
    opened_ms INTEGER NOT NULL,
    sent INTEGER NOT NULL DEFAULT 0,
    result TEXT NOT NULL,
    text TEXT
);
CREATE INDEX ai_precedents_ts ON ai_precedents (ts);
