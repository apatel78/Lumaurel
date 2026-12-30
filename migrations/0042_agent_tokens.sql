-- Tokens for a personal assistant: a few transaction endpoints and nothing else (src/web/agent.rs). Only a keyed hash is kept.
CREATE TABLE agent_tokens (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 60),
    token_hash text NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    revoked_at timestamptz
);

-- When a transaction was first pulled in. Unlike created_at, it stays when another row takes its place (a pending charge that posts).
ALTER TABLE transactions ADD COLUMN first_seen_at timestamptz NOT NULL DEFAULT now();
CREATE INDEX transactions_first_seen_idx ON transactions (first_seen_at, id);
UPDATE transactions SET first_seen_at = created_at;
-- A copy from an account's other source is as old as the row it was made from.
UPDATE transactions m SET first_seen_at = d.first_seen_at FROM transactions d
WHERE m.merged_from IS NOT NULL AND d.account_id = m.merged_from AND m.source_txn_id = 'merged:' || d.id AND d.first_seen_at < m.first_seen_at;
