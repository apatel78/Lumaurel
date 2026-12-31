-- Your own part of one 401(k) deposit, when you split it by hand; the rest is your employer's. NULL: the account's split.
ALTER TABLE transactions ADD COLUMN contribution_own_cents bigint CHECK (contribution_own_cents >= 0);
