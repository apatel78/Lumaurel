-- What you say you paid for a position, for when no source sends a cost. The share count and day it was typed
-- are kept, so later sales scale it down and later purchases can be added to it.
CREATE TABLE holding_costs (
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    security_id bigint NOT NULL REFERENCES securities(id) ON DELETE CASCADE,
    cost_cents bigint NOT NULL CHECK (cost_cents >= 0),
    quantity numeric NOT NULL CHECK (quantity > 0),
    set_on date NOT NULL,
    PRIMARY KEY (account_id, security_id)
);

-- Workplace plan funds have made-up ids and names like "FID GR CO POOL CL S", so their type wasn't recognised.
-- The same patterns as guess_security_type.
UPDATE securities SET security_type = 'mutual_fund'
WHERE NOT type_locked AND security_type = 'other'
  AND upper(name) ~ '(\mINDEX\M|\mPOOL CL\M|\mCOLLECTIVE\M|\mCOMMINGLED\M|\m(LGE|LRG|LG|MID|SM|SML) CP\M)';

-- "Deposit of 0.028739 ETH totaling $43.46." used to be named with the numbers half stripped out
-- ("Deposit Of 0. Eth Totaling $43.46."). The same naming as payees::trade_name.
UPDATE transactions SET payee_normalized =
  upper(substring(description_raw from '(?i)^\s*(?:deposit|withdrawal) of [0-9.,]+ ([a-z0-9]+) totaling \$')) ||
  CASE WHEN description_raw ~* '^\s*deposit' THEN ' DEPOSIT' ELSE ' WITHDRAWAL' END
WHERE description_raw ~* '^\s*(deposit|withdrawal) of [0-9.,]+ [a-z0-9]+ totaling \$'
  AND payee_normalized ~ 'TOTALING';
UPDATE transactions SET payee_normalized =
  upper(trim(substring(description_raw from '(?i)^\s*(?:buy|sell) [0-9.,]+ (?:shares? of )?(.+?) for \$')))
WHERE description_raw ~* '^\s*(buy|sell) [0-9.,]+ (shares? of )?.+? for \$'
  AND payee_normalized ~ '\mFOR EACH\M';
