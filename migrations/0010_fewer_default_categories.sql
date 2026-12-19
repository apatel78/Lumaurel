-- Fewer built-in categories:
--   Utilities -> Housing ("Housing & Utilities"), Gas -> Transportation,
--   Shopping is now "Clothing & Accessories", "Gifts & Donations" is now "Gifts",
--   Fees & Interest and Education -> Other, Loan Payment -> Transfer (paying down a loan
--   moves money, it isn't spending), Other Income removed (its deposits stay income).
-- Everything that pointed at a removed category moves to where it went. A category you
-- renamed keeps your name; one you already deleted is skipped.

CREATE FUNCTION pg_temp.merge_category(src text, dst text, adopt boolean DEFAULT false) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
  s bigint := (SELECT id FROM categories WHERE key = src);
  d bigint := (SELECT id FROM categories WHERE key = dst);
BEGIN
  IF s IS NULL THEN
    RETURN;
  END IF;
  IF d IS NULL AND adopt THEN
    -- Nothing to merge into (you deleted it): this one takes its place.
    UPDATE categories SET key = dst WHERE id = s;
    RETURN;
  END IF;
  IF d IS NULL THEN
    -- Removed outright (or its new home was deleted): transactions lose the category (and get sorted again); split
    -- lines can't, so the category stays, archived, while any line uses it.
    UPDATE transactions SET category_id = NULL, category_locked = false WHERE category_id = s;
    IF EXISTS (SELECT 1 FROM transaction_splits WHERE category_id = s) THEN
      UPDATE categories SET archived = true, key = NULL WHERE id = s;
      RETURN;
    END IF;
  ELSE
    UPDATE transactions SET category_id = d WHERE category_id = s;
    UPDATE transaction_splits SET category_id = d WHERE category_id = s;
    UPDATE category_rules SET set_category_id = d WHERE set_category_id = s;
    UPDATE recurring SET category_id = d WHERE category_id = s;
    UPDATE income_sources SET category_id = d WHERE category_id = s;
    -- A soft limit moves unless the other category already has one for that month.
    UPDATE budgets b SET category_id = d WHERE category_id = s
      AND NOT EXISTS (SELECT 1 FROM budgets x WHERE x.category_id = d AND x.effective_from = b.effective_from);
  END IF;
  DELETE FROM categories WHERE id = s;
END $$;

CREATE FUNCTION pg_temp.rename_category(k text, old_name text, new_name text) RETURNS void LANGUAGE sql AS $$
  UPDATE categories SET name = new_name WHERE key = k AND name = old_name
    AND NOT EXISTS (SELECT 1 FROM categories WHERE lower(name) = lower(new_name));
$$;

SELECT pg_temp.merge_category('utilities', 'housing', true);
SELECT pg_temp.rename_category('housing', 'Housing', 'Housing & Utilities');
SELECT pg_temp.merge_category('gas', 'transportation', true);
SELECT pg_temp.rename_category('shopping', 'Shopping', 'Clothing & Accessories');
SELECT pg_temp.rename_category('gifts', 'Gifts & Donations', 'Gifts');
SELECT pg_temp.merge_category('fees', 'other');
SELECT pg_temp.merge_category('education', 'other');
SELECT pg_temp.merge_category('loan_payment', 'transfer');
SELECT pg_temp.merge_category('other_income', NULL);

-- Kinds follow the new homes: loan payments are transfers; fees are ordinary expenses.
UPDATE transactions SET kind = 'transfer'
WHERE category_id = (SELECT id FROM categories WHERE key = 'transfer') AND kind IN ('expense', 'fee') AND NOT kind_locked;
UPDATE transactions SET kind = 'expense' WHERE kind = 'fee' AND NOT kind_locked
  AND category_id IS DISTINCT FROM (SELECT id FROM categories WHERE key = 'transfer');
