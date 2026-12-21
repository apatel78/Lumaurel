-- High-yield savings is its own kind of account.
ALTER TABLE accounts DROP CONSTRAINT accounts_account_type_check;
ALTER TABLE accounts ADD CONSTRAINT accounts_account_type_check
  CHECK (account_type IN ('checking','savings','hysa','credit_card','brokerage','retirement','hsa','loan','other'));
