-- Alerts sent by the live monitor. `message` is the structured alert as JSON, `text` what was sent.
CREATE TABLE alerts (
    id      INTEGER PRIMARY KEY,
    ts      INTEGER NOT NULL,
    rule    TEXT NOT NULL,
    key     TEXT NOT NULL,
    message TEXT NOT NULL,
    text    TEXT NOT NULL
);
CREATE INDEX alerts_ts ON alerts (ts);
CREATE INDEX alerts_key ON alerts (key);
