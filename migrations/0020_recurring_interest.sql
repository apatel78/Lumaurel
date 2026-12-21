-- A recurring item can be the interest a high-yield savings account pays. Its amount isn't typed:
-- it's worked out from the account's balance and APY, and refreshed whenever either changes.
ALTER TABLE recurring ADD COLUMN interest_account_id uuid REFERENCES accounts(id) ON DELETE CASCADE;
CREATE UNIQUE INDEX recurring_interest_account_idx ON recurring (interest_account_id) WHERE interest_account_id IS NOT NULL;
