-- What your employer put in, beside a 401(k) total you typed. NULL: not said, so the deposits here tell.
ALTER TABLE contribution_totals ADD COLUMN employer_cents bigint CHECK (employer_cents >= 0);
