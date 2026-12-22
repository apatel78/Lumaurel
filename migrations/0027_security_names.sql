-- SimpleFIN sometimes names a holding "1.000 shares of FIG", which replaced its real name.
-- The buy itself says what it was: "buy 1.000000 shares of Figma for $18.22 each".
UPDATE securities s SET name = coalesce(
  (SELECT (regexp_match(t.description_raw, '^\s*(?:buy|sell) [0-9.,]+ shares? of (.+?) for \$', 'i'))[1]
   FROM transactions t WHERE t.payee_normalized = s.symbol AND t.description_raw ~* '^\s*(buy|sell) [0-9.,]+ shares? of .+ for \$'
   ORDER BY t.posted_date DESC LIMIT 1), s.symbol)
WHERE s.symbol IS NOT NULL AND s.name ~* '^\s*[0-9][0-9.,]*\s+(shares?|units?|coins?)\M';
