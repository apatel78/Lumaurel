-- SimpleFIN sends a cost basis of 0 when the institution doesn't share it. Stored as 0 it
-- counted the whole value as gain; it's unknown.
UPDATE holding_snapshots SET cost_basis_cents = NULL
WHERE source = 'simplefin' AND cost_basis_cents = 0 AND market_value_cents <> 0;

-- Plaid's uninvested cash ("CUR:USD", "U S Dollar") was filed as "other".
UPDATE securities SET security_type = 'cash'
WHERE NOT type_locked AND security_type <> 'cash' AND (symbol LIKE 'CUR:%' OR upper(name) IN ('U S DOLLAR', 'US DOLLAR'));
