-- Every row each import's file held, new or not, so undoing one of two overlapping
-- files keeps what the other also has.
ALTER TABLE csv_imports ADD COLUMN contained_ids uuid[] NOT NULL DEFAULT '{}';
UPDATE csv_imports SET contained_ids = transaction_ids;
