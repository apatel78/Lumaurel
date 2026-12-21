-- When the same account arrives through two sources, the copy that counts also gets whatever
-- the other copy has that it lacks. Those copied rows remember where they came from, so
-- "Not a duplicate" can take them back out.
ALTER TABLE transactions ADD COLUMN merged_from uuid REFERENCES accounts(id) ON DELETE CASCADE;
ALTER TABLE balance_snapshots ADD COLUMN merged_from uuid REFERENCES accounts(id) ON DELETE CASCADE;
CREATE INDEX transactions_merged_from_idx ON transactions (merged_from) WHERE merged_from IS NOT NULL;
CREATE INDEX balance_snapshots_merged_from_idx ON balance_snapshots (merged_from) WHERE merged_from IS NOT NULL;
