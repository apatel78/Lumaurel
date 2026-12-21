-- Junk rows servicers send for loans (payments on paid-off loans, payoff dates) are archived, not lost.
ALTER TABLE archived_transactions DROP CONSTRAINT archived_transactions_reason_check;
ALTER TABLE archived_transactions ADD CONSTRAINT archived_transactions_reason_check
  CHECK (reason IN ('replaced_by_posted', 'voided_by_provider', 'amount_changed_splits', 'loan_junk'));

-- Clear out what is already there: everything synced onto a loan with nothing owed, and date-only rows.
WITH junk AS (
  SELECT t.* FROM transactions t JOIN accounts a ON a.id = t.account_id
  WHERE a.account_type = 'loan' AND t.source IN ('simplefin', 'plaid')
    AND t.note IS NULL AND NOT t.category_locked AND NOT t.kind_locked
    AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
    AND (t.description_raw ~ '^[[:space:]]*[0-9]{1,2}/[0-9]{1,2}/[0-9]{2,4}[[:space:]]*$'
         OR coalesce((SELECT b.balance_cents FROM balance_snapshots b WHERE b.account_id = a.id ORDER BY b.as_of_date DESC LIMIT 1), 1) = 0)
), archived AS (
  INSERT INTO archived_transactions (transaction_id, account_id, reason, row_data, splits)
  SELECT j.id, j.account_id, 'loan_junk', to_jsonb(j), '[]'::jsonb FROM junk j
  RETURNING transaction_id
)
DELETE FROM transactions WHERE id IN (SELECT transaction_id FROM archived);
