-- Money arriving on a credit card is a payment or a refund, never income. Ones with no matching withdrawal on record
-- (older than the checking history) were counted as income. Anything you set yourself stays.
UPDATE transactions t SET kind = CASE WHEN t.description_raw ~* '\m(PAYMENT|PYMT|AUTOPAY)\M' THEN 'transfer' ELSE 'refund' END, updated_at = now()
FROM accounts a
WHERE a.id = t.account_id AND a.account_type = 'credit_card' AND t.amount_cents > 0 AND t.kind = 'income'
  AND t.category_id IS NULL AND NOT t.category_locked AND NOT t.kind_locked
  AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id);
