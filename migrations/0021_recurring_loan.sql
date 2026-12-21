-- A recurring item can be the monthly payment on a loan, found from the payments already made.
ALTER TABLE recurring ADD COLUMN loan_account_id uuid REFERENCES accounts(id) ON DELETE CASCADE;
CREATE UNIQUE INDEX recurring_loan_account_idx ON recurring (loan_account_id) WHERE loan_account_id IS NOT NULL;
