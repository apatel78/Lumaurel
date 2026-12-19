-- The same real account can arrive through two sources (say Robinhood through both
-- SimpleFIN and Plaid). One copy counts; the other points at it and is always hidden,
-- so it's left out of every total, list and report and can't be counted twice.
ALTER TABLE accounts
    ADD COLUMN duplicate_of uuid REFERENCES accounts(id) ON DELETE SET NULL,
    -- You said "not a duplicate": never link this account automatically again.
    ADD COLUMN not_duplicate boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT accounts_duplicate_is_hidden CHECK (duplicate_of IS NULL OR (hidden AND duplicate_of <> id));
CREATE INDEX accounts_duplicate_of_idx ON accounts (duplicate_of) WHERE duplicate_of IS NOT NULL;
