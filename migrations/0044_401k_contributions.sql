-- 401(k)s and the like have their own yearly limit, counted apart from IRAs (src/contributions.rs).
ALTER TABLE accounts DROP CONSTRAINT accounts_tax_kind_check,
  ADD CONSTRAINT accounts_tax_kind_check CHECK (tax_kind IN ('roth', 'traditional', 'hsa', 'hsa_invest', 'k401', 'other'));
ALTER TABLE contribution_totals DROP CONSTRAINT contribution_totals_kind_check,
  ADD CONSTRAINT contribution_totals_kind_check CHECK (kind IN ('roth', 'traditional', 'hsa', 'k401'));
-- How much of each deposit is your own money, not your employer's, in hundredths of a percent. NULL: you haven't said.
ALTER TABLE accounts ADD COLUMN own_share smallint CHECK (own_share BETWEEN 0 AND 10000);
