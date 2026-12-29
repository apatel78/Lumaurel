-- Easier to tell apart, above all on a dark background. Only for a new install: one with accounts keeps the icons it has.
UPDATE categories c SET icon = v.new
FROM (VALUES ('groceries', '🛒', '🥦'), ('subscriptions', '🔁', '📺'), ('health', '🩺', '💊')) AS v(key, old, new)
WHERE c.key = v.key AND c.icon = v.old AND NOT EXISTS (SELECT 1 FROM accounts);
