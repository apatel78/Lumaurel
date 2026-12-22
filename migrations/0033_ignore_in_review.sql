-- Left without a category on purpose: out of "To review" and its count, still counted in spending as Uncategorized.
ALTER TABLE transactions ADD COLUMN review_ignored boolean NOT NULL DEFAULT false;

-- Merchants whose new transactions are ignored too.
CREATE TABLE review_ignored_payees (
    payee_normalized text PRIMARY KEY CHECK (payee_normalized <> ''),
    created_at timestamptz NOT NULL DEFAULT now()
);
