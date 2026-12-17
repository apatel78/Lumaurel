-- The whole schema. Money is whole cents in bigint; share quantities are exact numerics.
-- Times are timestamptz (stored in UTC); dates are the owner's local dates (APP_TIMEZONE).
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE EXTENSION IF NOT EXISTS pgcrypto;

-- Sign-in ------------------------------------------------------------------

CREATE TABLE passkeys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    credential_id text NOT NULL UNIQUE,
    -- The verified credential as webauthn-rs serializes it (public key, counter, flags).
    passkey jsonb NOT NULL,
    device_label text NOT NULL,
    backed_up boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz
);

-- Only an HMAC of the cookie token is stored, so a database leak can't be replayed.
CREATE TABLE owner_sessions (
    id text PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    user_agent text,
    restricted boolean NOT NULL DEFAULT false
);
CREATE INDEX owner_sessions_expires_idx ON owner_sessions (expires_at);

CREATE TABLE recovery_codes (
    id bigserial PRIMARY KEY,
    code_digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    used_at timestamptz
);

CREATE TABLE auth_attempts (
    id bigserial PRIMARY KEY,
    ip text NOT NULL,
    kind text NOT NULL,
    success boolean NOT NULL,
    attempted_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX auth_attempts_lookup_idx ON auth_attempts (ip, kind, attempted_at);

-- The passkey ceremony in progress (server-side state, referenced by a short-lived cookie).
CREATE TABLE webauthn_challenges (
    id text PRIMARY KEY,
    purpose text NOT NULL,
    state jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE app_settings (
    key text PRIMARY KEY,
    value jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Data sources and accounts ------------------------------------------------

CREATE TABLE connections (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    provider text NOT NULL CHECK (provider IN ('simplefin', 'plaid')),
    label text NOT NULL,
    secret_encrypted text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_sync_at timestamptz,
    last_success_at timestamptz,
    last_messages jsonb NOT NULL DEFAULT '[]'::jsonb,
    backoff_until timestamptz
);

CREATE TABLE provider_requests (
    id bigserial PRIMARY KEY,
    connection_id uuid NOT NULL REFERENCES connections(id) ON DELETE CASCADE,
    requested_at timestamptz NOT NULL DEFAULT now(),
    endpoint text NOT NULL,
    status integer
);
CREATE INDEX provider_requests_lookup_idx ON provider_requests (connection_id, requested_at);

CREATE TABLE accounts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    connection_id uuid REFERENCES connections(id) ON DELETE SET NULL,
    source_account_id text NOT NULL,
    source_conn_id text,
    institution text NOT NULL,
    source_name text NOT NULL,
    display_name text,
    account_type text NOT NULL CHECK (account_type IN ('checking','savings','credit_card','brokerage','retirement','hsa','loan','other')),
    type_locked boolean NOT NULL DEFAULT false,
    currency text NOT NULL DEFAULT 'USD',
    is_manual boolean NOT NULL DEFAULT false,
    hidden boolean NOT NULL DEFAULT false,
    include_in_spending boolean NOT NULL DEFAULT true,
    display_order integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_new_data_at timestamptz,
    last_seen_at timestamptz,
    extra jsonb
);
CREATE UNIQUE INDEX accounts_source_idx ON accounts (connection_id, source_account_id);

CREATE TABLE balance_snapshots (
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    as_of_date date NOT NULL,
    balance_cents bigint NOT NULL,
    available_cents bigint,
    source text NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, as_of_date)
);

CREATE TABLE securities (
    id bigserial PRIMARY KEY,
    source_key text NOT NULL UNIQUE,
    symbol text,
    name text NOT NULL,
    security_type text NOT NULL DEFAULT 'other',
    type_locked boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE holding_snapshots (
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    security_id bigint NOT NULL REFERENCES securities(id) ON DELETE CASCADE,
    as_of_date date NOT NULL,
    quantity numeric(28,10) NOT NULL,
    price_cents bigint,
    market_value_cents bigint NOT NULL,
    cost_basis_cents bigint,
    source text NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, security_id, as_of_date)
);
CREATE INDEX holding_snapshots_account_date_idx ON holding_snapshots (account_id, as_of_date);

CREATE TABLE sync_runs (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    trigger text NOT NULL,
    status text NOT NULL DEFAULT 'running',
    accounts_seen integer NOT NULL DEFAULT 0,
    txns_added integer NOT NULL DEFAULT 0,
    txns_updated integer NOT NULL DEFAULT 0,
    errors_list jsonb NOT NULL DEFAULT '[]'::jsonb,
    provider_messages jsonb NOT NULL DEFAULT '[]'::jsonb,
    note text
);
CREATE INDEX sync_runs_started_idx ON sync_runs (started_at);

-- Categories, rules, transactions -----------------------------------------

CREATE TABLE categories (
    id bigserial PRIMARY KEY,
    key text UNIQUE,
    name text NOT NULL,
    parent_id bigint,
    kind text NOT NULL CHECK (kind IN ('expense', 'income', 'transfer')),
    color text NOT NULL DEFAULT '#9ca3af',
    icon text,
    archived boolean NOT NULL DEFAULT false,
    sort_order integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX categories_name_idx ON categories (lower(name));

CREATE TABLE category_rules (
    id bigserial PRIMARY KEY,
    priority integer NOT NULL DEFAULT 100,
    field text NOT NULL DEFAULT 'payee',
    match text NOT NULL DEFAULT 'contains',
    pattern text NOT NULL,
    account_id uuid REFERENCES accounts(id) ON DELETE CASCADE,
    amount_min_cents bigint,
    amount_max_cents bigint,
    set_category_id bigint NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    enabled boolean NOT NULL DEFAULT true,
    match_count integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE transactions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    source_txn_id text NOT NULL,
    posted_date date NOT NULL,
    transacted_date date,
    amount_cents bigint NOT NULL,
    description_raw text NOT NULL,
    payee_raw text,
    payee_normalized text NOT NULL DEFAULT '',
    memo text,
    pending boolean NOT NULL DEFAULT false,
    category_id bigint REFERENCES categories(id) ON DELETE SET NULL,
    category_locked boolean NOT NULL DEFAULT false,
    kind text NOT NULL,
    kind_locked boolean NOT NULL DEFAULT false,
    transfer_group_id uuid,
    note text,
    source text NOT NULL,
    raw jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX transactions_source_idx ON transactions (account_id, source_txn_id);
CREATE INDEX transactions_account_date_idx ON transactions (account_id, posted_date);
CREATE INDEX transactions_category_date_idx ON transactions (category_id, posted_date);
CREATE INDEX transactions_date_idx ON transactions (posted_date);
-- Search (ledger::search uses exactly this expression).
CREATE INDEX transactions_search_trgm_idx ON transactions USING gin (
    lower(description_raw || ' ' || coalesce(payee_raw, '') || ' ' || payee_normalized || ' ' || coalesce(memo, '') || ' ' || coalesce(note, ''))
    gin_trgm_ops);

CREATE TABLE transaction_splits (
    id bigserial PRIMARY KEY,
    transaction_id uuid NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    amount_cents bigint NOT NULL,
    category_id bigint NOT NULL REFERENCES categories(id) ON DELETE RESTRICT,
    note text,
    position integer NOT NULL DEFAULT 0
);
CREATE INDEX transaction_splits_txn_idx ON transaction_splits (transaction_id);

-- Splits must add up to their transaction, checked when the database transaction commits.
CREATE FUNCTION check_transaction_splits() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  txn_id uuid := COALESCE(NEW.transaction_id, OLD.transaction_id);
  split_sum bigint;
  split_count int;
  txn_amount bigint;
BEGIN
  SELECT COALESCE(SUM(amount_cents), 0), COUNT(*) INTO split_sum, split_count
    FROM transaction_splits WHERE transaction_id = txn_id;
  IF split_count = 0 THEN
    RETURN NULL;
  END IF;
  SELECT amount_cents INTO txn_amount FROM transactions WHERE id = txn_id;
  IF txn_amount IS NOT NULL AND split_sum <> txn_amount THEN
    RAISE EXCEPTION 'Splits for transaction % add up to % but the transaction is %', txn_id, split_sum, txn_amount
      USING ERRCODE = 'check_violation';
  END IF;
  RETURN NULL;
END;
$$;
CREATE CONSTRAINT TRIGGER transaction_splits_sum_check AFTER INSERT OR UPDATE OR DELETE ON transaction_splits
  DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_transaction_splits();

-- Budgets, income, imports -------------------------------------------------

-- A monthly limit from effective_from on, until a newer row. Soft: no alerts.
CREATE TABLE budgets (
    id bigserial PRIMARY KEY,
    category_id bigint NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    monthly_limit_cents bigint CHECK (monthly_limit_cents IS NULL OR monthly_limit_cents >= 0),
    effective_from date NOT NULL CHECK (EXTRACT(day FROM effective_from) = 1),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (category_id, effective_from)
);

CREATE TABLE income_sources (
    id bigserial PRIMARY KEY,
    payee_normalized text NOT NULL UNIQUE,
    name text NOT NULL,
    cadence text NOT NULL,
    status text NOT NULL DEFAULT 'suggested',
    category_id bigint REFERENCES categories(id) ON DELETE SET NULL,
    typical_amount_cents bigint NOT NULL,
    deposit_count integer NOT NULL DEFAULT 0,
    last_seen date NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    decided_at timestamptz
);

CREATE TABLE csv_mappings (
    id bigserial PRIMARY KEY,
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind text NOT NULL,
    mapping jsonb NOT NULL,
    last_import_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (account_id, kind)
);

-- Default categories. Renaming or archiving them is fine; keys stay stable.
INSERT INTO categories (key, name, kind, color, sort_order) VALUES
  ('housing', 'Housing', 'expense', '#8b5cf6', 10),
  ('utilities', 'Utilities', 'expense', '#0ea5e9', 20),
  ('groceries', 'Groceries', 'expense', '#22c55e', 30),
  ('dining', 'Dining', 'expense', '#f97316', 40),
  ('gas', 'Gas', 'expense', '#eab308', 50),
  ('transportation', 'Transportation', 'expense', '#14b8a6', 60),
  ('shopping', 'Shopping', 'expense', '#ec4899', 70),
  ('subscriptions', 'Subscriptions', 'expense', '#6366f1', 80),
  ('health', 'Health', 'expense', '#ef4444', 90),
  ('travel', 'Travel', 'expense', '#06b6d4', 100),
  ('entertainment', 'Entertainment', 'expense', '#a855f7', 110),
  ('personal_care', 'Personal Care', 'expense', '#f472b6', 120),
  ('education', 'Education', 'expense', '#3b82f6', 130),
  ('gifts', 'Gifts & Donations', 'expense', '#f43f5e', 140),
  ('fees', 'Fees & Interest', 'expense', '#78716c', 150),
  ('loan_payment', 'Loan Payment', 'expense', '#64748b', 160),
  ('other', 'Other', 'expense', '#9ca3af', 170),
  ('paycheck', 'Paycheck', 'income', '#16a34a', 180),
  ('interest', 'Interest', 'income', '#15803d', 190),
  ('dividends', 'Dividends', 'income', '#166534', 200),
  ('other_income', 'Other Income', 'income', '#4ade80', 210),
  ('transfer', 'Transfer', 'transfer', '#94a3b8', 220);
