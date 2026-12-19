-- The stop the user planned for a trade (a price), written with the note; gives the trade's result in R.
ALTER TABLE trip_notes ADD COLUMN stop REAL;
