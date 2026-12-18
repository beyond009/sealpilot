-- AI features (all off until the user turns them on). Settings live in `settings` under 'ai';
-- the API key is sealed under 'ai_key'.

-- One row per model request, for the usage view and the daily request limit.
CREATE TABLE ai_usage (
    id            INTEGER PRIMARY KEY,
    ts            INTEGER NOT NULL,
    feature       TEXT NOT NULL,
    model         TEXT NOT NULL,
    input_tokens  INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL
);
CREATE INDEX ai_usage_ts ON ai_usage (ts);

-- Saved AI texts (trade reviews, weekly reviews), so reopening one does not ask the model again.
CREATE TABLE ai_notes (
    kind       TEXT NOT NULL,
    ref        TEXT NOT NULL,
    text       TEXT NOT NULL,
    model      TEXT NOT NULL,
    lang       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (kind, ref, lang)
);

-- Advice the AI added to an alert (sent as a follow-up message).
ALTER TABLE alerts ADD COLUMN advice TEXT;
