-- Every built-in category gets an icon (only where none was picked).
UPDATE categories c SET icon = v.icon
FROM (VALUES
  ('housing', '🏠'), ('utilities', '💡'), ('groceries', '🛒'), ('dining', '🍽️'), ('gas', '⛽'),
  ('transportation', '🚗'), ('shopping', '🛍️'), ('subscriptions', '🔁'), ('health', '🩺'), ('travel', '✈️'),
  ('entertainment', '🎬'), ('personal_care', '💇'), ('education', '🎓'), ('gifts', '🎁'), ('fees', '🧾'),
  ('loan_payment', '🏦'), ('other', '📦'), ('paycheck', '💵'), ('interest', '📈'), ('dividends', '💹'),
  ('other_income', '💰'), ('transfer', '🔄')
) AS v(key, icon)
WHERE c.key = v.key AND c.icon IS NULL;
