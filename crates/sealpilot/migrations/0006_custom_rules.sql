-- Rules the user wrote in JavaScript (docs/custom-rules.md). They run in a sandbox on every check.
CREATE TABLE custom_rules (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    source      TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 0,
    -- The rule's own memory (ctx.state), JSON.
    state       TEXT NOT NULL DEFAULT '{}',
    last_error  TEXT,
    last_run_at INTEGER,
    -- Failed runs in a row; the rule is turned off after too many.
    failures    INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
