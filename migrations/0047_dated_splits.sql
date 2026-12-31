-- How a 401(k)'s deposits are shared with your employer can change: [{"from": null, "share": 6000}, {"from": "2026-07-01", "share": 7000}],
-- in order, your own part in hundredths of a percent. The first is for everything before the next. NULL: you haven't said.
ALTER TABLE accounts ADD COLUMN own_shares jsonb;
UPDATE accounts SET own_shares = jsonb_build_array(jsonb_build_object('from', NULL, 'share', own_share)) WHERE own_share IS NOT NULL;
ALTER TABLE accounts DROP COLUMN own_share;
