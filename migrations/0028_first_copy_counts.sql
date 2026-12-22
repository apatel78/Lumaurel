-- Linking a bank through a second source used to hand the account over to the new copy when it had more transactions,
-- losing its name, place and page. The copy you had first counts now. These go back at the next sync (dedupe::link),
-- which also combines both copies' data in the same step. Investment accounts keep the copy that has their holdings.
INSERT INTO app_settings (key, value)
SELECT 'dedupe_restore', jsonb_agg(d.id)
FROM accounts d JOIN accounts k ON k.id = d.duplicate_of
WHERE d.created_at < k.created_at AND d.connection_id IS NOT NULL AND k.connection_id IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM holding_snapshots h WHERE h.account_id IN (d.id, k.id))
HAVING count(*) > 0
ON CONFLICT (key) DO NOTHING;
