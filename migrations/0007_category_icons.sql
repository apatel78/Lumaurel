-- categories.icon (reserved since 0001, unused until now): an emoji or symbol shown in
-- place of the color dot. Keep it short and without spaces.
UPDATE categories SET icon = NULL WHERE icon IS NOT NULL AND (char_length(btrim(icon)) NOT BETWEEN 1 AND 12 OR icon ~ '\s');
ALTER TABLE categories ADD CONSTRAINT categories_icon_short CHECK (icon IS NULL OR (char_length(icon) BETWEEN 1 AND 12 AND icon !~ '\s'));

-- The app used to swap built-in categories' stored colors for its own dark palette, so
-- picking a new color for one had no effect. Store that palette instead (only where the
-- original color was never changed); from now on the saved color is the one shown.
UPDATE categories c SET color = v.shown
FROM (VALUES
  ('housing', '#8b5cf6', '#338ced'), ('utilities', '#0ea5e9', '#eb6263'), ('groceries', '#22c55e', '#00a888'),
  ('dining', '#f97316', '#d28e05'), ('gas', '#eab308', '#e24d8b'), ('transportation', '#14b8a6', '#e24d8b'),
  ('shopping', '#ec4899', '#e76624'), ('subscriptions', '#6366f1', '#0aac23'), ('health', '#ef4444', '#9887ef'),
  ('travel', '#06b6d4', '#16b8d6'), ('entertainment', '#a855f7', '#c07be8'), ('other', '#9ca3af', '#8b8f97'),
  ('paycheck', '#16a34a', '#8b8f97'), ('interest', '#15803d', '#8b8f97'), ('dividends', '#166534', '#8b8f97'),
  ('other_income', '#4ade80', '#8b8f97'), ('transfer', '#94a3b8', '#6b6f78')
) AS v(key, original, shown)
WHERE c.key = v.key AND lower(c.color) = v.original;

-- Transfers are built in (detected automatically, not managed under Categories): make sure the
-- Transfer category exists and is active, and label any matched transfers left without it.
INSERT INTO categories (key, name, kind, color, sort_order)
SELECT 'transfer', CASE WHEN EXISTS (SELECT 1 FROM categories WHERE lower(name) = 'transfer') THEN 'Transfer (built-in)' ELSE 'Transfer' END,
       'transfer', '#6b6f78', 220
WHERE NOT EXISTS (SELECT 1 FROM categories WHERE key = 'transfer');
UPDATE categories SET archived = false WHERE key = 'transfer';
UPDATE transactions SET category_id = (SELECT id FROM categories WHERE key = 'transfer')
WHERE kind = 'transfer' AND category_id IS NULL AND NOT category_locked;
