-- Other categories a rule files its transactions under, besides set_category_id, where the money counts.
-- Of the same kind as the main one. See transactions.also_category_ids.
ALTER TABLE category_rules ADD COLUMN also_category_ids bigint[] NOT NULL DEFAULT '{}';
