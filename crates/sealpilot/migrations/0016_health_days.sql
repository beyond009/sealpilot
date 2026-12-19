-- Daily health figures sent from the user's iPhone (Apple Health, through a Shortcut): last night's
-- sleep, heart rate variability, resting heart rate and steps. One row per local day; a later send
-- the same day fills in or replaces the figures it carries.
CREATE TABLE health_days (
    day INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    sleep_min REAL,
    hrv_ms REAL,
    resting_hr REAL,
    steps REAL
);
