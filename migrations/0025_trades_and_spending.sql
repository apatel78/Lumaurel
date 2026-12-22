-- A buy or sell inside an investment account could be filed by a word in its text ("for $643.76 each" read as
-- a 76 gas station, "VERIZON" stock as a phone bill). Ones you filed yourself are left alone.
UPDATE transactions t SET category_id = NULL, kind = 'investment', updated_at = now()
FROM accounts a, categories c
WHERE a.id = t.account_id AND c.id = t.category_id AND NOT t.category_locked
  AND a.account_type IN ('brokerage', 'retirement', 'hsa') AND c.kind = 'expense'
  AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
  AND NOT EXISTS (SELECT 1 FROM category_rules r WHERE r.set_category_id = t.category_id AND r.enabled)
  AND t.description_raw ~* '(^\s*(buy|sell) [0-9.,]+ .*for \$|^\s*(buy|sell): |\myou (bought|sold)\M)';

-- An account first taken for a brokerage and then changed to a savings account kept "not spending", so payments
-- from it (Venmo, bills) never counted. Accounts whose type wasn't changed keep whatever you chose.
UPDATE accounts SET include_in_spending = true
WHERE account_type = 'hysa' AND type_locked AND NOT is_manual AND NOT include_in_spending;

-- Money sent to a brokerage or exchange is still yours, not spending (the same names as defaults::BROKERS).
UPDATE transactions t SET category_id = c.id, kind = 'transfer', updated_at = now()
FROM accounts a, categories c
WHERE a.id = t.account_id AND c.key = 'transfer' AND NOT c.archived
  AND a.account_type IN ('checking', 'savings', 'hysa') AND t.category_id IS NULL AND NOT t.category_locked
  AND t.kind IN ('expense', 'income')
  AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
  AND upper(t.description_raw) ~ '\m(ROBINHOOD|COINBASE|WEBULL|KRAKEN|ETRADE|E\*TRADE|BETTERMENT|VANGUARD|FIDELITY INVESTMENTS?|FID BKG SVC|INTERACTIVE BROKERS|SCHWAB BROKERAGE)\M';
