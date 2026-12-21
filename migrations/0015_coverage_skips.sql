-- Checks ("balance", "transactions", "holdings") you chose to skip for an account, such as one you haven't used in a year.
ALTER TABLE accounts ADD COLUMN coverage_skipped text[] NOT NULL DEFAULT '{}';
