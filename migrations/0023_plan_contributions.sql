-- A retirement plan contribution through Plaid is a "buy" with money going out, so it was stored as negative while
-- SimpleFIN stores the same contribution as money coming in. The two then didn't match, both were kept, and they
-- cancelled out in "you added". Money arriving in the plan is positive from every source now (see investment_txn).
UPDATE transactions t SET amount_cents = -amount_cents
WHERE source = 'plaid' AND merged_from IS NULL AND amount_cents < 0
  AND raw ->> 'type' = 'buy' AND raw ->> 'subtype' = 'contribution'
  AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id);
