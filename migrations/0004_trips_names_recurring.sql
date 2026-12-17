-- Trips: a named group of transactions (a weekend away, a wedding) with its own total.
CREATE TABLE trips (
    id bigserial PRIMARY KEY,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    start_date date,
    end_date date,
    note text CHECK (note IS NULL OR char_length(note) <= 500),
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (start_date IS NULL OR end_date IS NULL OR start_date <= end_date)
);

ALTER TABLE transactions
    ADD COLUMN trip_id bigint REFERENCES trips(id) ON DELETE SET NULL,
    -- Your own name for this one transaction; wins over the merchant name.
    ADD COLUMN display_name text CHECK (display_name IS NULL OR char_length(display_name) BETWEEN 1 AND 100);
CREATE INDEX transactions_trip_idx ON transactions (trip_id) WHERE trip_id IS NOT NULL;

-- Your name for every transaction from a merchant ("NETFLIX.COM" -> "Netflix").
CREATE TABLE payee_aliases (
    payee_normalized text PRIMARY KEY CHECK (payee_normalized <> ''),
    display_name text NOT NULL CHECK (char_length(display_name) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Bills and deposits you've confirmed repeat. The Upcoming card projects these.
CREATE TABLE recurring (
    id bigserial PRIMARY KEY,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    payee_normalized text NOT NULL DEFAULT '',
    amount_cents bigint NOT NULL,
    cadence text NOT NULL CHECK (cadence IN ('weekly', 'biweekly', 'semimonthly', 'monthly', 'quarterly', 'yearly')),
    next_date date NOT NULL,
    category_id bigint REFERENCES categories(id) ON DELETE SET NULL,
    active boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now()
);
-- Dismissed suggestions keep a row with active = false so they don't come back.
CREATE UNIQUE INDEX recurring_payee_idx ON recurring (payee_normalized) WHERE payee_normalized <> '';
