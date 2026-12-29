-- Money in that you split with a pay line (a paycheck, say) was turned back into a "refund" when its month was sorted
-- again. A split's kind follows its lines: all transfers, a transfer; money in with an income line, income; otherwise a
-- purchase or a refund.
UPDATE transactions t SET kind = k.kind, updated_at = now()
FROM (
  SELECT s.transaction_id, CASE
      WHEN bool_and(coalesce(c.kind, 'expense') = 'transfer') THEN 'transfer'
      WHEN x.amount_cents > 0 AND bool_or(c.kind = 'income') THEN 'income'
      WHEN x.amount_cents > 0 THEN 'refund'
      ELSE 'expense' END AS kind
  FROM transaction_splits s JOIN transactions x ON x.id = s.transaction_id LEFT JOIN categories c ON c.id = s.category_id
  GROUP BY s.transaction_id, x.amount_cents
) k
WHERE t.id = k.transaction_id AND t.kind <> k.kind;
