-- Plaid sometimes sends an investment transaction again under a new id, days later, and both were kept. New ones are
-- caught while syncing (txn_ingest::join_sent_again); this joins the ones already stored. Copies are archived, not lost.
ALTER TABLE archived_transactions DROP CONSTRAINT archived_transactions_reason_check;
ALTER TABLE archived_transactions ADD CONSTRAINT archived_transactions_reason_check
  CHECK (reason IN ('replaced_by_posted', 'voided_by_provider', 'amount_changed_splits', 'loan_junk', 'sent_again'));

-- The same down to the moment it happened, but from different syncs. What came together in one sync is counted apart (nth),
-- so two real purchases that look alike both stay.
CREATE TEMP TABLE sent_again ON COMMIT DROP AS
WITH alike AS (
  SELECT id, source_txn_id, raw, created_at,
         dense_rank() OVER (ORDER BY account_id, posted_date, amount_cents, description_raw, raw->>'transaction_datetime', raw->>'quantity', raw->>'security_id') AS grp,
         row_number() OVER (PARTITION BY account_id, posted_date, amount_cents, description_raw, raw->>'transaction_datetime', raw->>'quantity', raw->>'security_id', created_at ORDER BY id) AS nth
  FROM transactions
  WHERE source = 'plaid' AND source_txn_id LIKE 'inv:%' AND merged_from IS NULL AND NOT pending AND raw->>'transaction_datetime' IS NOT NULL
)
SELECT id, first_value(id) OVER oldest AS keep, first_value(source_txn_id) OVER newest AS sid, first_value(raw) OVER newest AS raw, created_at
FROM alike
WINDOW oldest AS (PARTITION BY grp, nth ORDER BY created_at, id), newest AS (PARTITION BY grp, nth ORDER BY created_at DESC, id DESC);
DELETE FROM sent_again a WHERE NOT EXISTS (SELECT 1 FROM sent_again b WHERE b.keep = a.keep AND b.id <> a.keep);

INSERT INTO archived_transactions (transaction_id, account_id, reason, replaced_by_source_txn_id, row_data, splits)
SELECT t.id, t.account_id, 'sent_again', s.sid, to_jsonb(t),
       coalesce((SELECT jsonb_agg(to_jsonb(x) ORDER BY x.position) FROM transaction_splits x WHERE x.transaction_id = t.id), '[]'::jsonb)
FROM sent_again s JOIN transactions t ON t.id = s.id WHERE s.id <> s.keep;

-- What you set on a copy goes to the one that stays, where that has nothing of its own.
UPDATE transactions k SET
  category_id = CASE WHEN d.category_locked AND NOT k.category_locked THEN d.category_id ELSE k.category_id END,
  category_once = CASE WHEN d.category_locked AND NOT k.category_locked THEN d.category_once ELSE k.category_once END,
  also_category_ids = CASE WHEN d.category_locked AND NOT k.category_locked THEN d.also_category_ids ELSE k.also_category_ids END,
  category_locked = k.category_locked OR d.category_locked,
  kind = CASE WHEN k.kind_locked THEN k.kind WHEN d.kind_locked OR (k.transfer_group_id IS NULL AND d.transfer_group_id IS NOT NULL) THEN d.kind ELSE k.kind END,
  kind_locked = k.kind_locked OR d.kind_locked,
  transfer_group_id = coalesce(k.transfer_group_id, d.transfer_group_id),
  review_ignored = k.review_ignored OR d.review_ignored,
  note = coalesce(k.note, d.note), display_name = coalesce(k.display_name, d.display_name), trip_id = coalesce(k.trip_id, d.trip_id)
FROM (
  SELECT DISTINCT ON (s.keep) s.keep, t.* FROM sent_again s JOIN transactions t ON t.id = s.id WHERE s.id <> s.keep
  ORDER BY s.keep, (t.category_locked OR t.kind_locked OR t.note IS NOT NULL OR t.display_name IS NOT NULL OR t.trip_id IS NOT NULL) DESC, (t.transfer_group_id IS NOT NULL) DESC, t.created_at DESC
) d WHERE k.id = d.keep;
INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, note, position)
SELECT c.keep, x.amount_cents, x.category_id, x.note, x.position
FROM (SELECT DISTINCT ON (s.keep) s.keep, s.id FROM sent_again s WHERE s.id <> s.keep AND EXISTS (SELECT 1 FROM transaction_splits x WHERE x.transaction_id = s.id) ORDER BY s.keep, s.created_at DESC) c
JOIN transaction_splits x ON x.transaction_id = c.id
WHERE NOT EXISTS (SELECT 1 FROM transaction_splits y WHERE y.transaction_id = c.keep);

DELETE FROM transactions WHERE id IN (SELECT id FROM sent_again WHERE id <> keep);
UPDATE transactions t SET source_txn_id = s.sid, raw = s.raw, updated_at = now() FROM sent_again s WHERE s.id = s.keep AND t.id = s.id;
