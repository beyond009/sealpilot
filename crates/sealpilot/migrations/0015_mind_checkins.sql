-- Daily state check-in: mood, sleep and stress (1-5), the user's own emotion tags and a note.
-- One per local day; checking in again the same day replaces it.
CREATE TABLE mind_checkins (
    day INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    mood INTEGER NOT NULL,
    sleep INTEGER NOT NULL,
    stress INTEGER NOT NULL,
    tags TEXT NOT NULL DEFAULT '[]',
    note TEXT NOT NULL DEFAULT ''
);
