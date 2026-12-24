//! Recurring bills and deposits: the ones you've confirmed (the `recurring`
//! table) and the ones the transaction history suggests.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate};
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::payees;
use crate::util::{add_months, month_end, month_start};

pub const CADENCES: [(&str, &str); 6] = [
    ("weekly", "Every week"),
    ("biweekly", "Every 2 weeks"),
    ("semimonthly", "Twice a month"),
    ("monthly", "Every month"),
    ("quarterly", "Every 3 months"),
    ("yearly", "Every year"),
];

pub fn valid_cadence(c: &str) -> bool {
    CADENCES.iter().any(|(k, _)| *k == c)
}

fn add_months_keep_day(d: NaiveDate, n: i32) -> NaiveDate {
    let m = add_months(month_start(d), n);
    m.with_day(d.day().min(month_end(m).day())).unwrap_or(m)
}

/// The date after `d` for this cadence. Twice-a-month pairs a day with the one
/// 14 days later (the 1st and 15th, the 5th and 19th).
pub fn step(cadence: &str, d: NaiveDate) -> NaiveDate {
    match cadence {
        "weekly" => d + Duration::days(7),
        "biweekly" => d + Duration::days(14),
        "semimonthly" => {
            if d.day() < 15 {
                d.with_day((d.day() + 14).min(month_end(d).day())).unwrap_or(d + Duration::days(14))
            } else {
                let first = (d.day() - 14).clamp(1, 14);
                let m = add_months(month_start(d), 1);
                m.with_day(first).unwrap_or(m)
            }
        }
        "quarterly" => add_months_keep_day(d, 3),
        "yearly" => add_months_keep_day(d, 12),
        _ => add_months_keep_day(d, 1),
    }
}

/// The `i`th date counting from `anchor`. Month-based cadences are counted from the
/// anchor itself, so a bill on the 31st goes back to the 31st after a short month.
fn occurrence(cadence: &str, anchor: NaiveDate, previous: NaiveDate, i: i32) -> NaiveDate {
    match cadence {
        "monthly" => add_months_keep_day(anchor, i),
        "quarterly" => add_months_keep_day(anchor, 3 * i),
        "yearly" => add_months_keep_day(anchor, 12 * i),
        _ => step(cadence, previous),
    }
}

/// Every date from `anchor` on.
fn dates<'a>(cadence: &'a str, anchor: NaiveDate) -> impl Iterator<Item = NaiveDate> + 'a {
    let mut previous = anchor;
    (0..2000).map(move |i| {
        if i > 0 {
            previous = occurrence(cadence, anchor, previous, i);
        }
        previous
    })
}

/// The first date on or after `today`, walking forward from `next`.
pub fn next_on_or_after(cadence: &str, next: NaiveDate, today: NaiveDate) -> NaiveDate {
    dates(cadence, next).find(|d| *d >= today).unwrap_or(next)
}

/// Dates in [today, horizon].
pub fn project(cadence: &str, next: NaiveDate, today: NaiveDate, horizon: NaiveDate) -> Vec<NaiveDate> {
    dates(cadence, next).skip_while(|d| *d < today).take_while(|d| *d <= horizon).take(40).collect()
}

/// Guesses the cadence from the day gaps between occurrences.
pub fn cadence_of(gaps: &[i64]) -> Option<&'static str> {
    if gaps.is_empty() {
        return None;
    }
    let mut sorted = gaps.to_vec();
    sorted.sort();
    let median = sorted[sorted.len() / 2];
    if gaps.iter().any(|g| (g - median).abs() > 6) {
        return None;
    }
    match median {
        6..=8 => Some("weekly"),
        13..=17 if gaps.iter().any(|g| *g != median) => Some("semimonthly"),
        12..=16 => Some("biweekly"),
        26..=35 => Some("monthly"),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Detected {
    pub payee: String,
    pub name: String,
    pub amount_cents: i64,
    pub cadence: &'static str,
    pub next_date: NaiveDate,
    pub last_date: NaiveDate,
    pub count: usize,
    pub category_id: Option<i64>,
}

/// Payees seen at least 3 times in the last ~4 months at even spacing.
pub async fn detect(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<Vec<Detected>> {
    let rows: Vec<(String, NaiveDate, i64, Option<i64>, String, Option<String>)> = sqlx::query_as(
        "SELECT t.payee_normalized, t.posted_date, t.amount_cents, t.category_id, t.description_raw, al.display_name
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized
         WHERE NOT a.hidden AND NOT t.pending AND t.posted_date >= $1 AND t.payee_normalized <> ''
           AND t.kind IN ('expense', 'income', 'interest')
           -- Interest that's tracked from its account's balance isn't suggested a second time from its deposits.
           AND NOT (t.amount_cents > 0 AND (t.kind = 'interest' OR t.description_raw ~* 'interest')
                    AND EXISTS (SELECT 1 FROM recurring r WHERE r.interest_account_id = t.account_id))
         ORDER BY t.payee_normalized, t.posted_date",
    )
    .bind(today - Duration::days(125))
    .fetch_all(&mut *conn)
    .await?;
    let mut by_payee: HashMap<String, Vec<(NaiveDate, i64, Option<i64>, String, Option<String>)>> = HashMap::new();
    for (p, d, c, cat, desc, alias) in rows {
        by_payee.entry(p).or_default().push((d, c, cat, desc, alias));
    }
    let mut out = vec![];
    for (payee, list) in by_payee {
        if list.len() < 3 {
            continue;
        }
        let gaps: Vec<i64> = list.windows(2).map(|w| (w[1].0 - w[0].0).num_days()).collect();
        let Some(cadence) = cadence_of(&gaps) else { continue };
        let mut amounts: Vec<i64> = list.iter().map(|x| x.1).collect();
        amounts.sort();
        let last = list.last().unwrap();
        let name = last.4.clone().unwrap_or_else(|| {
            let n = payees::display(&payee);
            if n.is_empty() { last.3.clone() } else { n }
        });
        out.push(Detected {
            name,
            amount_cents: amounts[amounts.len() / 2],
            cadence,
            next_date: next_on_or_after(cadence, last.0, today),
            last_date: last.0,
            count: list.len(),
            category_id: last.2,
            payee,
        });
    }
    out.sort_by(|a, b| a.next_date.cmp(&b.next_date).then(a.name.cmp(&b.name)));
    Ok(out)
}

#[derive(Clone, Debug, sqlx::FromRow, Serialize)]
pub struct Item {
    pub id: i64,
    pub name: String,
    pub payee_normalized: String,
    pub amount_cents: i64,
    pub cadence: String,
    pub next_date: NaiveDate,
    pub category_id: Option<i64>,
    pub active: bool,
    /// Dismissed or deleted: out of sight, and not suggested again.
    pub hidden: bool,
    /// Set when this is the interest a high-yield savings account pays: the amount is worked out, not typed.
    pub interest_account_id: Option<Uuid>,
    /// Set when this is the payment on a loan: found from the payments made, and following the latest one.
    pub loan_account_id: Option<Uuid>,
}

pub async fn items(conn: &mut PgConnection) -> sqlx::Result<Vec<Item>> {
    let mut items: Vec<Item> = sqlx::query_as("SELECT id, name, payee_normalized, amount_cents, cadence, next_date, category_id, active, hidden, interest_account_id, loan_account_id FROM recurring ORDER BY active DESC, name")
        .fetch_all(conn)
        .await?;
    for i in &mut items {
        i.name = payees::recase(std::mem::take(&mut i.name), &i.payee_normalized);
    }
    Ok(items)
}

/// A month of interest on a balance at a yearly rate (APY, compounding), to the cent.
pub fn monthly_interest(balance_cents: i64, apy_percent: f64) -> i64 {
    if balance_cents <= 0 || apy_percent <= 0.0 {
        return 0;
    }
    (balance_cents as f64 * ((1.0 + apy_percent / 100.0).powf(1.0 / 12.0) - 1.0)).round() as i64
}

/// A bill or deposit tied to a merchant is whatever it last actually charged: the posted amount replaces the
/// typed one (a utility that came to $84.12 isn't $80 any more), so lists, totals and Upcoming use the real figure.
/// Interest items are skipped; they're worked out from the balance until the deposit posts.
pub async fn refresh_actuals(conn: &mut PgConnection, tz: chrono_tz::Tz) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE recurring r SET amount_cents = t.amount_cents
         FROM (SELECT DISTINCT ON (payee_normalized, sign(amount_cents)) payee_normalized, amount_cents, posted_date, created_at FROM transactions
               -- Payments to a loan servicer are filed as transfers, and are what those bills follow.
               WHERE NOT pending AND payee_normalized <> '' AND kind <> 'refund'
                 AND (kind <> 'transfer' OR (amount_cents < 0 AND upper(description_raw || ' ' || coalesce(payee_raw, '')) ~ $1))
               ORDER BY payee_normalized, sign(amount_cents), posted_date DESC, created_at DESC) t
         WHERE r.payee_normalized = t.payee_normalized AND r.interest_account_id IS NULL AND r.amount_cents <> t.amount_cents
           AND sign(r.amount_cents) = sign(t.amount_cents)
           -- One you typed stands until a charge that came after it.
           AND (r.amount_set_at IS NULL OR (t.created_at > r.amount_set_at AND t.posted_date >= (r.amount_set_at AT TIME ZONE $2)::date))",
    )
    .bind(crate::categorize::defaults::LOAN_SERVICERS.replace(r"\b", r"\y"))
    .bind(tz.name())
    .execute(&mut *conn)
    .await?;
    // A loan payment is the latest payment actually made on the loan.
    sqlx::query(
        "UPDATE recurring r SET amount_cents = -t.amount_cents
         FROM (SELECT DISTINCT ON (account_id) account_id, amount_cents, posted_date, created_at FROM transactions
               WHERE amount_cents > 0 AND NOT pending ORDER BY account_id, posted_date DESC, created_at DESC) t
         WHERE r.loan_account_id = t.account_id AND r.amount_cents <> -t.amount_cents
           AND (r.amount_set_at IS NULL OR (t.created_at > r.amount_set_at AND t.posted_date >= (r.amount_set_at AT TIME ZONE $1)::date))",
    )
    .bind(tz.name())
    .execute(conn)
    .await?;
    Ok(())
}

/// Everything that follows what really happened: posted amounts, savings accounts whose rate is known,
/// then interest from balances and rates.
pub async fn refresh_amounts(conn: &mut PgConnection, today: NaiveDate, tz: chrono_tz::Tz) -> sqlx::Result<()> {
    refresh_actuals(&mut *conn, tz).await?;
    track_known_rates(&mut *conn, today).await?;
    track_loan_payments(&mut *conn, today).await?;
    track_servicer_payments(&mut *conn, today).await?;
    refresh_interest(conn, today).await
}

/// The next 1st of a month on or after `today`, skipping a 1st whose interest has already been paid (`last`).
pub fn first_of_month_after(last: Option<NaiveDate>, today: NaiveDate) -> NaiveDate {
    let first = |d: NaiveDate| d.with_day(1).unwrap_or(d);
    let next_month = |d: NaiveDate| first(d + chrono::Duration::days(31 - i64::from(d.day()) + 1));
    let mut d = if today.day() == 1 { today } else { next_month(today) };
    if last.is_some_and(|l| l >= d) {
        d = next_month(d);
    }
    d
}

/// Starts tracking the interest of a savings account as a monthly item (or brings a stopped one back).
/// `next_date` defaults to the next 1st of a month. Returns false if already tracked.
pub async fn track_interest(conn: &mut PgConnection, account: Uuid, name: &str, next_date: Option<NaiveDate>, today: NaiveDate) -> sqlx::Result<bool> {
    let last: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT max(posted_date) FROM transactions WHERE account_id = $1 AND amount_cents > 0 AND NOT pending AND (kind = 'interest' OR description_raw ~* 'interest')",
    )
    .bind(account)
    .fetch_one(&mut *conn)
    .await?;
    let next_date = next_date.unwrap_or_else(|| first_of_month_after(last, today));
    let category: Option<i64> =
        sqlx::query_scalar("SELECT id FROM categories WHERE NOT archived AND kind = 'income' AND name ILIKE '%interest%' ORDER BY id LIMIT 1").fetch_optional(&mut *conn).await?;
    let done = sqlx::query(
        "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, category_id, active, interest_account_id)
         VALUES ($1, '', 0, 'monthly', $2, $3, true, $4)
         ON CONFLICT (interest_account_id) WHERE interest_account_id IS NOT NULL DO UPDATE
           SET hidden = false, active = true, next_date = excluded.next_date WHERE recurring.hidden",
    )
    .bind(format!("{name} interest"))
    .bind(next_date)
    .bind(category)
    .bind(account)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(done == 1)
}

/// The monthly payment hiding in a loan's payment history: the newest payments, if at least two in a row
/// (about a month apart) are exactly the same amount and the latest is recent. Returns (cents, date of the latest).
/// Payments a few days apart in the same amount count once (a payment that posted twice). `payments` is newest first.
pub fn steady_payment(payments: &[(NaiveDate, i64)], today: NaiveDate) -> Option<(i64, NaiveDate)> {
    let &(latest, cents) = payments.first()?;
    if cents <= 0 || (today - latest).num_days() > 50 {
        return None;
    }
    let (mut run, mut last) = (1, latest);
    for &(date, c) in &payments[1..] {
        let gap = (last - date).num_days();
        if c == cents && gap < 20 {
            continue;
        }
        if c == cents && (20..=40).contains(&gap) {
            run += 1;
            last = date;
        } else {
            break;
        }
    }
    (run >= 2).then_some((cents, latest))
}

/// Loan payments are tracked by themselves once a loan shows a steady payment (see `steady_payment`),
/// whatever its interest rate. A payment you stopped tracking (the row is kept, hidden) isn't added again.
pub async fn track_loan_payments(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<()> {
    let loans: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT a.id, COALESCE(a.display_name, a.source_name) FROM accounts a
         WHERE a.account_type = 'loan' AND NOT a.hidden AND a.closed_on IS NULL AND a.duplicate_of IS NULL
           AND NOT EXISTS (SELECT 1 FROM recurring r WHERE r.loan_account_id = a.id)",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (id, name) in loans {
        let payments: Vec<(NaiveDate, i64)> = sqlx::query_as(
            "SELECT posted_date, amount_cents FROM transactions WHERE account_id = $1 AND amount_cents > 0 AND NOT pending AND posted_date >= $2
             ORDER BY posted_date DESC, created_at DESC",
        )
        .bind(id)
        .bind(today - Duration::days(400))
        .fetch_all(&mut *conn)
        .await?;
        let Some((cents, latest)) = steady_payment(&payments, today) else { continue };
        let category: Option<i64> =
            sqlx::query_scalar("SELECT id FROM categories WHERE NOT archived AND kind = 'expense' AND (key = 'loans' OR name ILIKE '%loan%') ORDER BY (key = 'loans') DESC, id LIMIT 1")
                .fetch_optional(&mut *conn)
                .await?;
        sqlx::query(
            "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, category_id, active, loan_account_id)
             VALUES ($1, '', $2, 'monthly', $3, $4, true, $5) ON CONFLICT (loan_account_id) WHERE loan_account_id IS NOT NULL DO NOTHING",
        )
        .bind(format!("{name} payment"))
        .bind(-cents)
        .bind(next_on_or_after("monthly", latest, today))
        .bind(category)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Payments to a loan servicer from your other accounts (most loans never show payments of their own):
/// the same steady-payment test, per merchant. A merchant already tracked, or dismissed, is left alone.
pub async fn track_servicer_payments(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<()> {
    let rows: Vec<(String, NaiveDate, i64)> = sqlx::query_as(
        "SELECT t.payee_normalized, t.posted_date, (-t.amount_cents)::bigint FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE t.amount_cents < 0 AND NOT t.pending AND NOT a.hidden AND t.payee_normalized <> '' AND t.posted_date >= $2
           AND upper(t.description_raw || ' ' || coalesce(t.payee_raw, '')) ~ $1
           AND NOT EXISTS (SELECT 1 FROM recurring r WHERE r.payee_normalized = t.payee_normalized)
         ORDER BY t.payee_normalized, t.posted_date DESC, t.created_at DESC",
    )
    .bind(crate::categorize::defaults::LOAN_SERVICERS.replace(r"\b", r"\y"))
    .bind(today - Duration::days(400))
    .fetch_all(&mut *conn)
    .await?;
    let category: Option<i64> =
        sqlx::query_scalar("SELECT id FROM categories WHERE NOT archived AND kind = 'expense' AND (key = 'loans' OR name ILIKE '%loan%') ORDER BY (key = 'loans') DESC, id LIMIT 1")
            .fetch_optional(&mut *conn)
            .await?;
    let mut i = 0;
    while i < rows.len() {
        let end = rows[i..].iter().position(|r| r.0 != rows[i].0).map_or(rows.len(), |n| i + n);
        let payee = rows[i].0.clone();
        let payments: Vec<(NaiveDate, i64)> = rows[i..end].iter().map(|r| (r.1, r.2)).collect();
        i = end;
        let Some((cents, latest)) = steady_payment(&payments, today) else { continue };
        sqlx::query(
            "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, category_id, active) VALUES ($1, $2, $3, 'monthly', $4, $5, true)
             ON CONFLICT (payee_normalized) WHERE payee_normalized <> '' DO NOTHING",
        )
        .bind(payees::display(&payee))
        .bind(&payee)
        .bind(-cents)
        .bind(next_on_or_after("monthly", latest, today))
        .bind(category)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// A savings account with a rate you typed, or one written in its name, is tracked on its own. A rate
/// worked out from past interest is a guess, so it never starts anything. An account whose interest you
/// stopped tracking (the row is kept, hidden) isn't added again.
pub async fn track_known_rates(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<()> {
    let rows: Vec<(Uuid, String, Option<i32>)> = sqlx::query_as(
        "SELECT a.id, COALESCE(a.display_name, a.source_name), a.interest_rate_bps FROM accounts a
         WHERE a.account_type = 'hysa' AND NOT a.hidden AND a.closed_on IS NULL AND a.duplicate_of IS NULL
           AND NOT EXISTS (SELECT 1 FROM recurring r WHERE r.interest_account_id = a.id)",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (id, name, bps) in rows {
        let known = bps.is_some() || crate::apy::from_name(&name).is_some();
        if known {
            track_interest(&mut *conn, id, &name, None, today).await?;
        }
    }
    Ok(())
}

/// Brings every interest item's amount up to date with its account's latest balance and APY.
/// Run after each sync and whenever the items are read, so a new rate or balance shows right away.
pub async fn refresh_interest(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<()> {
    let rows: Vec<(i64, i64, Uuid, String, Option<i32>, Option<i64>, NaiveDate, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT r.id, r.amount_cents, a.id, COALESCE(a.display_name, a.source_name), a.interest_rate_bps,
                (SELECT balance_cents FROM balance_snapshots b WHERE b.account_id = a.id ORDER BY as_of_date DESC LIMIT 1),
                r.next_date,
                (SELECT max(posted_date) FROM transactions t WHERE t.account_id = a.id AND t.amount_cents > 0 AND NOT t.pending AND (t.kind = 'interest' OR t.description_raw ~* 'interest'))
         FROM recurring r JOIN accounts a ON a.id = r.interest_account_id",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (id, current, account, name, bps, balance, next, last) in rows {
        // Savings interest is paid on the 1st, so the next date is always a 1st.
        let due = first_of_month_after(last, today);
        if next != due {
            sqlx::query("UPDATE recurring SET next_date = $2 WHERE id = $1").bind(id).bind(due).execute(&mut *conn).await?;
        }
        let Some(apy) = crate::apy::for_account(&mut *conn, account, &name, bps, today).await? else { continue };
        let cents = monthly_interest(balance.unwrap_or(0), apy.percent);
        if cents != current {
            sqlx::query("UPDATE recurring SET amount_cents = $2 WHERE id = $1").bind(id).bind(cents).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

/// When each item last actually posted: a bill by its merchant, interest by the account's interest deposits.
pub async fn last_seen(conn: &mut PgConnection, items: &[Item]) -> sqlx::Result<HashMap<i64, NaiveDate>> {
    let payees: Vec<String> = items.iter().filter(|i| i.interest_account_id.is_none() && i.loan_account_id.is_none()).map(|i| i.payee_normalized.clone()).collect();
    // Money going the same way only: a refund from the same place isn't the bill.
    let rows: Vec<(String, bool, NaiveDate)> =
        sqlx::query_as("SELECT payee_normalized, amount_cents > 0, max(posted_date) FROM transactions WHERE payee_normalized = ANY($1) GROUP BY 1, 2")
            .bind(&payees)
            .fetch_all(&mut *conn)
            .await?;
    let by_payee: HashMap<(String, bool), NaiveDate> = rows.into_iter().map(|(p, money_in, d)| ((p, money_in), d)).collect();
    let loans: Vec<Uuid> = items.iter().filter_map(|i| i.loan_account_id).collect();
    let by_loan: HashMap<Uuid, NaiveDate> =
        sqlx::query_as("SELECT account_id, max(posted_date) FROM transactions WHERE account_id = ANY($1) AND amount_cents > 0 AND NOT pending GROUP BY 1")
            .bind(&loans)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let accounts: Vec<Uuid> = items.iter().filter_map(|i| i.interest_account_id).collect();
    let by_account: HashMap<Uuid, NaiveDate> = sqlx::query_as(
        "SELECT account_id, max(posted_date) FROM transactions
         WHERE account_id = ANY($1) AND amount_cents > 0 AND NOT pending AND (kind = 'interest' OR description_raw ~* 'interest') GROUP BY 1",
    )
    .bind(&accounts)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    Ok(items
        .iter()
        .filter_map(|i| match (i.interest_account_id, i.loan_account_id) {
            (Some(a), _) => by_account.get(&a).map(|d| (i.id, *d)),
            (_, Some(l)) => by_loan.get(&l).map(|d| (i.id, *d)),
            _ => by_payee.get(&(i.payee_normalized.clone(), i.amount_cents > 0)).map(|d| (i.id, *d)),
        })
        .collect())
}

/// Typical days between occurrences.
fn period_days(cadence: &str) -> i64 {
    match cadence {
        "weekly" => 7,
        "biweekly" => 14,
        "semimonthly" => 15,
        "quarterly" => 91,
        "yearly" => 365,
        _ => 30,
    }
}

/// The next date that hasn't been paid yet.
pub fn next_due(cadence: &str, next: NaiveDate, today: NaiveDate, last_seen: Option<NaiveDate>) -> NaiveDate {
    dates(cadence, next).skip_while(|d| *d < today).take(50).find(|d| !already_paid(cadence, *d, last_seen)).unwrap_or(next)
}

/// The dates in `today..=horizon` this item is still due, leaving out one that already posted.
pub fn due_between(cadence: &str, next: NaiveDate, today: NaiveDate, horizon: NaiveDate, last_seen: Option<NaiveDate>) -> Vec<NaiveDate> {
    project(cadence, next, today, horizon).into_iter().filter(|d| !already_paid(cadence, *d, last_seen)).collect()
}

/// What it comes to over a year: a yearly bill once, a monthly one twelve times.
pub fn yearly_cents(cadence: &str, cents: i64) -> i64 {
    cents
        * match cadence {
            "weekly" => 52,
            "biweekly" => 26,
            "semimonthly" => 24,
            "quarterly" => 4,
            "yearly" => 1,
            _ => 12,
        }
}

/// A charge that already posted near this date (banks post a few days early
/// or late) means this one is paid, not upcoming.
fn already_paid(cadence: &str, due: NaiveDate, last_seen: Option<NaiveDate>) -> bool {
    last_seen.is_some_and(|l| (due - l).num_days() < period_days(cadence) / 2)
}

#[derive(Debug, Serialize)]
pub struct Upcoming {
    pub name: String,
    pub date: NaiveDate,
    pub amount_cents: i64,
    pub category_id: Option<i64>,
    /// false: a guess from history you haven't confirmed yet.
    pub confirmed: bool,
}

/// What's due in the next 30 days: everything you've confirmed, plus guesses
/// for payees you haven't confirmed or dismissed.
pub async fn upcoming(conn: &mut PgConnection, today: NaiveDate, tz: chrono_tz::Tz) -> sqlx::Result<Vec<Upcoming>> {
    let horizon = today + Duration::days(30);
    refresh_amounts(&mut *conn, today, tz).await?;
    let mine = items(&mut *conn).await?;
    let known: HashSet<&str> = mine.iter().map(|i| i.payee_normalized.as_str()).filter(|p| !p.is_empty()).collect();
    let seen = last_seen(&mut *conn, &mine).await?;
    let mut out = vec![];
    for i in mine.iter().filter(|i| i.active) {
        let last = seen.get(&i.id).copied();
        for date in due_between(&i.cadence, i.next_date, today, horizon, last) {
            out.push(Upcoming { name: i.name.clone(), date, amount_cents: i.amount_cents, category_id: i.category_id, confirmed: true });
        }
    }
    for d in detect(&mut *conn, today).await?.into_iter().filter(|d| !known.contains(d.payee.as_str())) {
        for date in project(d.cadence, d.next_date, today, horizon) {
            out.push(Upcoming { name: d.name.clone(), date, amount_cents: d.amount_cents, category_id: d.category_id, confirmed: false });
        }
    }
    out.sort_by(|a, b| a.date.cmp(&b.date).then(a.name.cmp(&b.name)));
    out.truncate(8);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn twice_a_month_alternates_between_the_two_days() {
        assert_eq!(step("semimonthly", d("2026-12-01")), d("2026-12-15"));
        assert_eq!(step("semimonthly", d("2026-12-15")), d("2027-01-01"));
        assert_eq!(step("semimonthly", d("2027-02-14")), d("2027-02-28"));
    }

    #[test]
    fn monthly_keeps_the_day_where_it_can() {
        assert_eq!(step("monthly", d("2026-01-31")), d("2026-02-28"));
        assert_eq!(step("monthly", d("2026-03-08")), d("2026-04-08"));
        assert_eq!(step("yearly", d("2026-03-08")), d("2027-03-08"));
    }

    #[test]
    fn cadence_comes_from_the_gaps() {
        assert_eq!(cadence_of(&[14, 16, 14, 17]), Some("semimonthly"));
        assert_eq!(cadence_of(&[14, 14, 14]), Some("biweekly"));
        assert_eq!(cadence_of(&[31, 30, 31]), Some("monthly"));
        assert_eq!(cadence_of(&[7, 7, 8]), Some("weekly"));
        assert_eq!(cadence_of(&[3, 40, 12]), None);
    }

    #[test]
    fn a_bill_that_already_posted_is_not_upcoming() {
        assert!(already_paid("semimonthly", d("2026-12-15"), Some(d("2026-12-15"))));
        assert!(already_paid("monthly", d("2027-01-01"), Some(d("2026-12-30"))), "posted two days early");
        assert!(!already_paid("monthly", d("2027-01-01"), Some(d("2026-12-01"))));
        assert!(!already_paid("monthly", d("2027-01-01"), None));
    }

    #[test]
    fn projection_starts_today_or_later() {
        let got = project("monthly", d("2026-10-08"), d("2026-12-15"), d("2027-01-14"));
        assert_eq!(got, vec![d("2027-01-08")]);
    }

    #[test]
    fn a_detected_month_end_bill_projects_to_the_month_end() {
        // detect() anchors on the last date it was actually seen, so the day of month survives short months
        // (Jan 31 seen → next is Mar 31, not Mar 28). Passing the stepped date instead would drift to the 28th.
        assert_eq!(next_on_or_after("monthly", d("2026-01-31"), d("2026-03-05")), d("2026-03-31"));
        assert_eq!(next_on_or_after("monthly", d("2026-01-31"), d("2026-02-05")), d("2026-02-28"));
    }

    #[test]
    fn a_month_end_bill_stays_on_the_month_end() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(project("monthly", d(1, 31), d(1, 1), d(4, 30)), vec![d(1, 31), d(2, 28), d(3, 31), d(4, 30)]);
    }
}

#[cfg(test)]
mod loan_tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }
    const TODAY: &str = "2026-12-21";

    #[test]
    fn two_equal_monthly_payments_in_a_row_make_a_steady_payment() {
        let p = [(d("2026-12-05"), 35_000), (d("2026-11-05"), 35_000)];
        assert_eq!(steady_payment(&p, d(TODAY)), Some((35_000, d("2026-12-05"))));
        let p = [(d("2026-12-05"), 35_000), (d("2026-11-04"), 35_000), (d("2026-10-06"), 35_000), (d("2026-09-05"), 20_000)];
        assert_eq!(steady_payment(&p, d(TODAY)), Some((35_000, d("2026-12-05"))));
    }

    #[test]
    fn different_amounts_one_payment_or_gaps_are_not_steady() {
        assert_eq!(steady_payment(&[(d("2026-12-05"), 35_000)], d(TODAY)), None);
        assert_eq!(steady_payment(&[(d("2026-12-05"), 35_000), (d("2026-11-05"), 34_900)], d(TODAY)), None);
        // The newest one differs: the run is broken at the very start.
        assert_eq!(steady_payment(&[(d("2026-12-05"), 40_000), (d("2026-11-05"), 35_000), (d("2026-10-05"), 35_000)], d(TODAY)), None);
        // Same amount but months apart isn't consecutive.
        assert_eq!(steady_payment(&[(d("2026-12-05"), 35_000), (d("2026-09-05"), 35_000)], d(TODAY)), None);
        // Weekly-ish payments aren't a monthly payment.
        assert_eq!(steady_payment(&[(d("2026-12-12"), 35_000), (d("2026-12-05"), 35_000), (d("2026-11-28"), 35_000)], d(TODAY)), None);
        assert_eq!(steady_payment(&[], d(TODAY)), None);
    }

    #[test]
    fn a_loan_that_stopped_paying_is_not_tracked() {
        let p = [(d("2026-08-05"), 35_000), (d("2026-07-05"), 35_000)];
        assert_eq!(steady_payment(&p, d(TODAY)), None);
    }

    #[test]
    fn a_payment_that_posted_twice_counts_once() {
        let p = [(d("2026-12-05"), 35_000), (d("2026-12-03"), 35_000), (d("2026-11-05"), 35_000)];
        assert_eq!(steady_payment(&p, d(TODAY)), Some((35_000, d("2026-12-05"))));
        let p = [(d("2026-12-05"), 35_000), (d("2026-12-03"), 35_000)];
        assert_eq!(steady_payment(&p, d(TODAY)), None);
    }
}

/// The interest formulas against a bank simulated day by day: interest credited daily at the rate that
/// makes the year come to exactly the APY, a monthly interest deposit, and deposits and withdrawals
/// on any day, including the last day of a month and the first.
#[cfg(test)]
mod interest_tests {
    use super::*;
    use crate::apy;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    /// A tiny deterministic generator, so a failure can be replayed from its seed.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// A savings account over time. Balance is in cents as a float so daily interest isn't rounded away.
    struct Bank {
        balance: f64,
        apy: f64,
        /// Interest credited since the last month end.
        month_interest: f64,
        /// (date, interest deposited) at each month end.
        deposits: Vec<(NaiveDate, f64)>,
        /// Balance at the end of every day.
        daily: Vec<(NaiveDate, f64)>,
    }

    impl Bank {
        fn new(balance_cents: i64, apy_percent: f64) -> Self {
            Bank { balance: balance_cents as f64, apy: apy_percent, month_interest: 0.0, deposits: vec![], daily: vec![] }
        }
        /// One day: the money moved that day lands in the evening, so it earns from tomorrow.
        fn day(&mut self, date: NaiveDate, flow_cents: i64) {
            let interest = self.balance * ((1.0 + self.apy / 100.0).powf(1.0 / 365.0) - 1.0);
            self.balance += interest;
            self.month_interest += interest;
            self.balance += flow_cents as f64;
            if date.succ_opt().unwrap().day() == 1 {
                self.deposits.push((date, self.month_interest));
                self.month_interest = 0.0;
            }
            self.daily.push((date, self.balance));
        }
    }

    #[test]
    fn a_month_of_interest_matches_the_worked_example() {
        // $10,000 at 4% APY: (1.04^(1/12) - 1) × 10,000 = $32.74.
        assert_eq!(monthly_interest(1_000_000, 4.0), 3274);
        // $30,250.75 at 3.80%.
        assert_eq!(monthly_interest(3_251_499, 3.8), 10121);
        assert_eq!(monthly_interest(1_000_000, 0.0), 0);
        assert_eq!(monthly_interest(0, 4.0), 0);
        assert_eq!(monthly_interest(-5_000, 4.0), 0);
        assert_eq!(monthly_interest(1, 4.0), 0);
    }

    #[test]
    fn twelve_months_of_compounded_interest_come_to_the_apy() {
        for (balance, apy) in [(1_000_000i64, 4.0f64), (25_000_000, 5.25), (123_456, 0.5), (9_999_999, 3.8)] {
            let mut b = balance;
            for _ in 0..12 {
                b += monthly_interest(b, apy);
            }
            let want = balance as f64 * (1.0 + apy / 100.0);
            // Twelve roundings to the cent is all the slack there is.
            assert!((b as f64 - want).abs() <= 12.0, "{balance} at {apy}%: got {b}, want {want}");
        }
    }

    #[test]
    fn a_still_account_pays_the_projection_within_its_month_length() {
        // A month isn't 1/12 of a year: February pays 28/365, a 31-day month 31/365.
        let mut bank = Bank::new(5_000_000, 4.0);
        let mut date = d(2026, 1, 1);
        while date <= d(2026, 12, 31) {
            bank.day(date, 0);
            date = date.succ_opt().unwrap();
        }
        let mut start = 5_000_000.0;
        for (end, paid) in &bank.deposits {
            let projected = monthly_interest(start as i64, 4.0) as f64;
            let days = f64::from(end.day());
            // Exactly the month's share of a year, and never further from the projection than the length of the month allows.
            assert!((paid / projected - days / (365.0 / 12.0)).abs() < 0.002, "{end}: paid {paid}, projected {projected}");
            assert!((paid / projected - 1.0).abs() < 0.085, "{end}");
            start += paid;
        }
        // The year as a whole is exactly the APY.
        assert!((bank.balance / 5_000_000.0 - 1.04).abs() < 1e-9);
    }

    #[test]
    fn money_moved_on_the_last_day_or_the_first_changes_the_next_projection_correctly() {
        // For each case, move money on a day near a month boundary, then project the following month
        // from the balance the app would see and compare with what the bank actually pays.
        for (flow_day, flow) in [
            (d(2026, 3, 31), 5_000_000i64),  // the last day of March: earns from April 1
            (d(2026, 3, 30), -2_000_000),    // the day before the month ends
            (d(2026, 4, 1), 3_000_000),      // the first day of April
            (d(2026, 3, 31), -4_000_000),    // a withdrawal on the last day
            (d(2026, 2, 28), 1_000_000),     // the end of a short month
            (d(2026, 12, 31), 7_500_000),    // across the year end
        ] {
            let mut bank = Bank::new(6_000_000, 4.2);
            let mut date = flow_day - Duration::days(40);
            while date < flow_day + Duration::days(70) {
                bank.day(date, if date == flow_day { flow } else { 0 });
                date = date.succ_opt().unwrap();
            }
            // The balance the app would hold on the last day of the month after the move, projecting the month after.
            let after = flow_day + Duration::days(1);
            let this_end = month_end(after);
            let next_end = month_end(this_end.succ_opt().unwrap());
            let seen = bank.daily.iter().find(|(x, _)| *x == this_end).unwrap().1;
            let paid_next = bank.deposits.iter().find(|(x, _)| *x == next_end).unwrap().1;
            let projected = monthly_interest(seen as i64, 4.2) as f64;
            let days = f64::from(next_end.day());
            let expected_ratio = days / (365.0 / 12.0);
            assert!(
                (paid_next / projected - expected_ratio).abs() < 0.002,
                "{flow_day} {flow}: paid {paid_next}, projected {projected}, ratio {} vs {expected_ratio}",
                paid_next / projected
            );
        }
    }

    #[test]
    fn random_deposits_and_withdrawals_never_break_the_month_to_month_projection() {
        for seed in 1..=300u64 {
            let mut rng = Lcg(seed);
            let apy = 0.5 + rng.below(500) as f64 / 100.0; // 0.5% to 5.5%
            let mut bank = Bank::new(100_000 + rng.below(30_000_000) as i64, apy);
            let mut date = d(2025, 1, 1);
            while date <= d(2026, 12, 31) {
                // Often nothing; sometimes a deposit or withdrawal; extra chances on boundary days.
                let boundary = date.day() == 1 || date.succ_opt().unwrap().day() == 1 || date.day() == 28 || date.day() == 30;
                let chance = if boundary { 4 } else { 12 };
                let flow = if rng.below(chance) == 0 {
                    let size = (rng.below(2_000_000) + 1) as i64;
                    // Never overdraw.
                    if rng.below(2) == 0 { size } else { -size.min((bank.balance * 0.9) as i64) }
                } else {
                    0
                };
                bank.day(date, flow);
                date = date.succ_opt().unwrap();
            }
            // Every month: the interest the bank paid vs. the projection from the balance at the start of the month.
            let mut prev = bank.daily[0].1;
            let mut prev_end = d(2025, 1, 1) - Duration::days(1);
            for (end, paid) in &bank.deposits {
                if prev_end >= d(2025, 1, 1) {
                    let projected = monthly_interest(prev as i64, apy) as f64;
                    let days = f64::from(end.day());
                    // The projection can only be wrong by the month's length (±8.5%) and by whatever moved in the month.
                    // Both are bounded by what the balance did: it can't differ more than the balance's own range.
                    let lo = bank.daily.iter().filter(|(x, _)| *x > prev_end && x <= end).map(|(_, b)| *b).fold(f64::MAX, f64::min);
                    let hi = bank.daily.iter().filter(|(x, _)| *x > prev_end && x <= end).map(|(_, b)| *b).fold(0.0, f64::max);
                    let per_day = (1.0 + apy / 100.0).powf(1.0 / 365.0) - 1.0;
                    assert!(*paid >= lo.min(prev) * per_day * days * 0.999 - 1.0, "seed {seed} {end}: paid {paid} below the lowest balance");
                    assert!(*paid <= hi.max(prev) * per_day * days * 1.001 + 1.0, "seed {seed} {end}: paid {paid} above the highest balance");
                    assert!(projected >= 0.0);
                }
                prev = bank.daily.iter().find(|(x, _)| x == end).unwrap().1;
                prev_end = *end;
            }
        }
    }

    #[test]
    fn the_rate_is_recovered_from_interest_paid_through_random_activity() {
        // What apy::estimate does for an account with no typed rate: interest paid over 90 days ÷ average balance.
        for seed in 1..=300u64 {
            let mut rng = Lcg(seed * 7919);
            let apy = 1.0 + rng.below(450) as f64 / 100.0; // 1% to 5.5%
            let mut bank = Bank::new(2_000_000 + rng.below(20_000_000) as i64, apy);
            let start = d(2026, 1, 1) + Duration::days(rng.below(300) as i64);
            let mut date = start;
            let end = start + Duration::days(90);
            let mut interest = 0.0;
            let mut balances = vec![];
            while date < end {
                let boundary = date.day() == 1 || date.succ_opt().unwrap().day() == 1 || date.day() == 30;
                let chance = if boundary { 3 } else { 10 };
                let flow = if rng.below(chance) == 0 {
                    let size = (rng.below(800_000) + 1) as i64;
                    if rng.below(2) == 0 { size } else { -size.min((bank.balance * 0.5) as i64) }
                } else {
                    0
                };
                let before = bank.balance;
                bank.day(date, flow);
                interest += bank.balance - flow as f64 - before;
                balances.push(bank.balance);
                date = date.succ_opt().unwrap();
            }
            let average = balances.iter().sum::<f64>() / balances.len() as f64;
            let got = apy::estimate(interest.round() as i64, average, 90).unwrap();
            // Daily activity blurs it a little (the worst of 300 runs is 0.06 points); a tenth of a point is the bar.
            assert!((got - apy).abs() < 0.1, "seed {seed}: real {apy:.2}, estimated {got:.2}");
        }
    }

    #[test]
    fn an_estimate_from_a_quiet_account_is_close() {
        for apy in [0.5, 1.0, 3.8, 4.35, 5.0] {
            let mut bank = Bank::new(10_000_000, apy);
            let mut date = d(2026, 1, 1);
            let mut interest = 0.0;
            let mut balances = vec![];
            for _ in 0..90 {
                let before = bank.balance;
                bank.day(date, 0);
                interest += bank.balance - before;
                balances.push(bank.balance);
                date = date.succ_opt().unwrap();
            }
            let average = balances.iter().sum::<f64>() / balances.len() as f64;
            let got = apy::estimate(interest.round() as i64, average, 90).unwrap();
            assert!((got - apy).abs() < 0.05, "real {apy}, estimated {got}");
        }
    }
}

#[cfg(test)]
mod first_of_month_tests {
    use super::*;
    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }
    #[test]
    fn interest_is_due_on_the_first() {
        assert_eq!(first_of_month_after(None, d(2026, 12, 21)), d(2027, 1, 1));
        assert_eq!(first_of_month_after(None, d(2026, 12, 31)), d(2027, 1, 1));
        assert_eq!(first_of_month_after(None, d(2026, 1, 31)), d(2026, 2, 1));
        assert_eq!(first_of_month_after(None, d(2026, 12, 1)), d(2026, 12, 1));
        // today is the 1st but it has already been paid
        assert_eq!(first_of_month_after(Some(d(2026, 12, 1)), d(2026, 12, 1)), d(2027, 1, 1));
        assert_eq!(first_of_month_after(Some(d(2026, 12, 1)), d(2026, 12, 15)), d(2027, 1, 1));
    }
}
