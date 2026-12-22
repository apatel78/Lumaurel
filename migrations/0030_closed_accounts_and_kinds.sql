-- The day an account was closed. It leaves the lists and today's totals; its history stays.
ALTER TABLE accounts ADD COLUMN closed_on date;

-- An account made for a file that's still at "Check columns". It isn't shown anywhere until something is imported.
ALTER TABLE accounts ADD COLUMN pending_import boolean NOT NULL DEFAULT false;

-- Money back from a shop, or moved over from an account that isn't linked, isn't income. (The same wording as
-- categorize/defaults.rs.) Only what counts as income changes: no category is touched, and anything you set yourself stays.
UPDATE transactions t SET kind = CASE WHEN t.description_raw ~* '\m(REFUND|REFUNDED|REVERSAL|REVERSED|CHARGEBACK|(PURCHASE|MERCHANDISE|DEBIT CARD|CARD|POS) (RETURN|CREDIT))\M' THEN 'refund' ELSE 'transfer' END,
  updated_at = now()
FROM accounts a
WHERE a.id = t.account_id AND a.account_type IN ('checking', 'savings', 'hysa') AND t.amount_cents > 0 AND t.kind = 'income'
  AND t.category_id IS NULL AND NOT t.category_locked AND NOT t.kind_locked
  AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
  AND (
    (t.description_raw ~* '\m(REFUND|REFUNDED|REVERSAL|REVERSED|CHARGEBACK|(PURCHASE|MERCHANDISE|DEBIT CARD|CARD|POS) (RETURN|CREDIT))\M'
      AND t.description_raw !~* '\m(TAX|IRS|TREAS|PAYROLL|SALARY)\M')
    OR (t.description_raw ~* '\m(TRANSFER FROM ([^,;]* )?(CHECKING|CHK|SAVINGS|SAV|BROKERAGE|MONEY MARKET|ACCT|ACCOUNT|SHARE|[X.*#]*[0-9]+)|(ONLINE|INTERNAL|INTERNET|ACCOUNT|ACCT|FUNDS|MOBILE) (BANKING )?(TRANSFER|XFER)|TRANSFER (IN|CREDIT)|XFER)\M'
      AND t.description_raw !~* '\m(ZELLE|VENMO|CASH ?APP|PAYPAL|WIRE|PAYROLL|SALARY|DIR(ECT)? DEP(OSIT)?|INVOICE)\M')
  );
