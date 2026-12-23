-- When you typed a bill's amount yourself: it stands until a newer charge posts.
ALTER TABLE recurring ADD COLUMN amount_set_at timestamptz;
