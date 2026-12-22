-- Saved while reviewing, for these transactions only: the merchant's other ones don't follow it.
ALTER TABLE transactions ADD COLUMN category_once boolean NOT NULL DEFAULT false;

-- A buy or sell isn't half of a transfer, but one could be matched to an unrelated deposit of the same amount.
CREATE TEMP TABLE trade_pairs ON COMMIT DROP AS
SELECT DISTINCT t.transfer_group_id AS id FROM transactions t JOIN accounts a ON a.id = t.account_id
WHERE t.transfer_group_id IS NOT NULL AND NOT t.category_locked AND a.account_type IN ('brokerage', 'retirement', 'hsa')
  AND t.description_raw ~* '(^\s*(buy|sell) [0-9.,]+ .*for \$|^\s*(buy|sell): |\myou (bought|sold)\M)';

UPDATE transactions t SET category_id = NULL, kind = 'investment', updated_at = now()
FROM accounts a WHERE a.id = t.account_id AND t.transfer_group_id IN (SELECT id FROM trade_pairs)
  AND NOT t.category_locked AND NOT t.kind_locked AND t.kind = 'transfer' AND a.account_type IN ('brokerage', 'retirement', 'hsa');

UPDATE transactions SET transfer_group_id = NULL, updated_at = now() WHERE transfer_group_id IN (SELECT id FROM trade_pairs);
DROP TABLE trade_pairs;
