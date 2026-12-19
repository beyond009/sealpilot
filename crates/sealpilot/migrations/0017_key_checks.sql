-- Periodic re-check of each account's key (DESIGN.md, "Key re-check"). Additive: an account that was never
-- re-checked keeps key_state 'ok' and NULL times, as it was accepted read-only when it was added.
-- key_state: 'ok' (read-only), 'unsafe' (the key can trade or withdraw), 'invalid' (revoked or rejected).
ALTER TABLE accounts ADD COLUMN key_state TEXT NOT NULL DEFAULT 'ok';
-- When the exchange last answered a check (ms), and its problems (JSON array of strings; no secrets).
ALTER TABLE accounts ADD COLUMN key_checked_at INTEGER;
ALTER TABLE accounts ADD COLUMN key_problems TEXT;
-- The last check that got no answer (network, rate limit, server error): its kind and time. Not a failure.
ALTER TABLE accounts ADD COLUMN key_error TEXT;
ALTER TABLE accounts ADD COLUMN key_error_at INTEGER;
-- The state the owner was last alerted about, so an unchanged state never alerts twice.
ALTER TABLE accounts ADD COLUMN key_alerted TEXT;
