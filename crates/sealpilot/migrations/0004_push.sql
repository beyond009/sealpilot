-- Browser push subscriptions. `secret` is the sealed subscription JSON (its endpoint URL and keys).
CREATE TABLE push_subscriptions (
    id            INTEGER PRIMARY KEY,
    endpoint_hash TEXT NOT NULL UNIQUE,
    label         TEXT NOT NULL,
    secret        TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);
