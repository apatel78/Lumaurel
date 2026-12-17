-- Nothing a sync touches is ever lost. When a provider stops reporting a pending
-- charge (it posted under a new id, or the bank voided it), the row is copied here
-- before it leaves the transactions table, along with any splits it had.
CREATE TABLE archived_transactions (
    id bigserial PRIMARY KEY,
    transaction_id uuid NOT NULL,
    account_id uuid NOT NULL,
    reason text NOT NULL CHECK (reason IN ('replaced_by_posted', 'voided_by_provider', 'amount_changed_splits')),
    replaced_by_source_txn_id text,
    row_data jsonb NOT NULL,
    splits jsonb NOT NULL DEFAULT '[]'::jsonb,
    archived_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX archived_transactions_account_idx ON archived_transactions (account_id, archived_at);

-- One-time links (shown as a QR code while signed in) that let a second device,
-- such as your iPhone, register its own passkey. Stored as keyed hashes.
CREATE TABLE enroll_links (
    token_digest text PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz
);
