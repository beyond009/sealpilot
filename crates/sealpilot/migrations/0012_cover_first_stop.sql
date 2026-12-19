-- The first stop price the monitor saw on the loss side of each watched position: the trade's
-- planned stop on the trades page when the user did not write one.
ALTER TABLE trip_stop_cover ADD COLUMN first_stop_px REAL;
