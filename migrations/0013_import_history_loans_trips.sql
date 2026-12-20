-- What each import was, so the list can say and holdings files can be undone too.
ALTER TABLE csv_imports
    ADD COLUMN kind text NOT NULL DEFAULT 'transactions',
    ADD COLUMN file_name text,
    ADD COLUMN first_date date,
    ADD COLUMN last_date date,
    ADD COLUMN holdings_date date,
    ADD COLUMN holdings_before jsonb;

-- Loan terms you type in, for the payoff estimate.
ALTER TABLE accounts
    ADD COLUMN interest_rate_bps integer CHECK (interest_rate_bps BETWEEN 0 AND 10000),
    ADD COLUMN monthly_payment_cents bigint CHECK (monthly_payment_cents > 0);

-- A trip's budget, and the currency you spent in with your own exchange rate.
ALTER TABLE trips
    ADD COLUMN budget_cents bigint CHECK (budget_cents > 0),
    ADD COLUMN currency text CHECK (currency ~ '^[A-Z]{3}$'),
    ADD COLUMN fx_rate double precision CHECK (fx_rate > 0);
