-- Each CSV import of transactions, so it can be undone: the rows it added, and the
-- balance that was there before if it wrote one.
CREATE TABLE csv_imports (
    id bigserial PRIMARY KEY,
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    imported_at timestamptz NOT NULL DEFAULT now(),
    transaction_ids uuid[] NOT NULL,
    balance_date date,
    previous_balance_cents bigint,
    previous_balance_source text
);
