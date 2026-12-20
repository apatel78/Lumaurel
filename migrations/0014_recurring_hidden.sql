-- A suggestion you dismissed, or a tracked bill you deleted, stays out of both lists and isn't suggested again.
ALTER TABLE recurring ADD COLUMN hidden boolean NOT NULL DEFAULT false;
