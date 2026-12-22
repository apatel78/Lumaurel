-- A counted account can borrow the cost basis its copy through another source knows (SimpleFIN sends none
-- for Fidelity, Plaid does). The borrowed figure remembers where it came from, so it's taken back when the
-- two are no longer linked and re-checked when positions change. No foreign key: when the lender is
-- deleted the figure must be cleared, not kept untagged, and the pooling step does that.
ALTER TABLE holding_snapshots ADD COLUMN cost_basis_from uuid;
CREATE INDEX holding_snapshots_cost_basis_from_idx ON holding_snapshots (cost_basis_from) WHERE cost_basis_from IS NOT NULL;

-- Balances copied from a duplicate say so in their source ("merged:plaid"). Every writer (a sync, a balance
-- you type, a file) sets its own source, so a copied day the account's own source later overwrites is seen
-- to be its own and isn't taken back out with the copies.
UPDATE balance_snapshots SET source = 'merged:' || source WHERE merged_from IS NOT NULL AND source NOT LIKE 'merged:%';
