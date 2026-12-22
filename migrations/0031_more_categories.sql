-- Other categories you also filed a transaction under. It shows up in them, but its money counts only in category_id.
-- Only ever set by hand. Not used on a split, whose lines each have their own category.
ALTER TABLE transactions ADD COLUMN also_category_ids bigint[] NOT NULL DEFAULT '{}';
