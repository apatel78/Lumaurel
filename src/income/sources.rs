//! Regular payers: detected as suggestions or added by you, then confirmed or removed.

use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, Duration, NaiveDate};
use sqlx::PgConnection;
use uuid::Uuid;

use super::detect::{self, Deposit};
use crate::categorize::{classifier, payees};
use crate::util::{add_months, month_end, month_key};

pub const BUCKETS: [&str; 4] = ["paychecks", "interest", "dividends", "other"];

pub fn bucket_label(b: &str) -> &'static str {
    match b {
        "paychecks" => "Paychecks",
        "interest" => "Interest",
        "dividends" => "Dividends",
        _ => "Other",
    }
}

/// ~13 months of deposits into checking and savings (not transfers, refunds, interest or dividends), by payee.
async fn deposits_by_payee(db: &mut PgConnection, today: NaiveDate) -> sqlx::Result<BTreeMap<String, Vec<Deposit>>> {
    let rows: Vec<(String, NaiveDate, i64, String)> = sqlx::query_as(
        "SELECT t.payee_normalized, t.posted_date, t.amount_cents, t.description_raw
         FROM transactions t
         JOIN accounts a ON a.id = t.account_id
         LEFT JOIN categories c ON c.id = t.category_id
         WHERE t.amount_cents > 0 AND t.posted_date >= $1 AND NOT t.pending AND NOT a.hidden
           AND a.account_type IN ('checking', 'savings', 'hysa')
           AND t.kind NOT IN ('transfer', 'refund', 'interest')
           AND coalesce(c.key, '') NOT IN ('interest', 'dividends', 'transfer')
           AND (c.kind IS NULL OR c.kind = 'income')
           AND t.payee_normalized <> ''
         ORDER BY t.payee_normalized, t.posted_date",
    )
    .bind(today - Duration::days(400))
    .fetch_all(&mut *db)
    .await?;
    let mut by_payee: BTreeMap<String, Vec<Deposit>> = BTreeMap::new();
    for (payee, d, c, desc) in rows {
        by_payee.entry(payee).or_default().push(Deposit { posted_date: d, amount_cents: c, description: desc });
    }
    Ok(by_payee)
}

/// Records regular payers among the deposits and returns how many are listed.
/// Ones you confirmed, dismissed or removed keep their status; stats are refreshed.
pub async fn refresh(db: &mut PgConnection, today: NaiveDate) -> sqlx::Result<i64> {
    let by_payee = deposits_by_payee(&mut *db, today).await?;
    let paycheck: Option<i64> = sqlx::query_scalar("SELECT id FROM categories WHERE key = 'paycheck'").fetch_optional(&mut *db).await?;
    let mut found = 0;
    for (payee, deposits) in by_payee {
        let Some(s) = detect::suggest(&deposits) else { continue };
        let status: String = sqlx::query_scalar(
            "INSERT INTO income_sources (payee_normalized, name, category_id, cadence, typical_amount_cents, deposit_count, last_seen)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (payee_normalized) DO UPDATE SET cadence = excluded.cadence, typical_amount_cents = excluded.typical_amount_cents,
               deposit_count = excluded.deposit_count, last_seen = excluded.last_seen
             RETURNING status",
        )
        .bind(&payee)
        .bind(payees::display(&payee))
        .bind(paycheck)
        .bind(s.cadence)
        .bind(s.typical_amount_cents)
        .bind(s.deposit_count as i32)
        .bind(s.last_seen)
        .fetch_one(&mut *db)
        .await?;
        found += i64::from(status != "removed");
    }
    Ok(found)
}

/// From now on this source's deposits are tagged with the category. Call inside a transaction.
pub async fn confirm(db: &mut PgConnection, source_id: i64, category_id: Option<i64>) -> Result<(), String> {
    let kind: Option<String> = match category_id {
        Some(id) => sqlx::query_scalar("SELECT kind FROM categories WHERE id = $1").bind(id).fetch_optional(&mut *db).await.map_err(|e| e.to_string())?,
        None => None,
    };
    if kind.as_deref() != Some("income") {
        return Err("Pick an income category".into());
    }
    sqlx::query("UPDATE income_sources SET status = 'confirmed', category_id = $2, decided_at = now() WHERE id = $1")
        .bind(source_id)
        .bind(category_id)
        .execute(&mut *db)
        .await
        .map_err(|e| e.to_string())?;
    classifier::classify_range(db, None, None).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Takes a payer off the list for good: its deposits stop being tagged, and it's remembered so the next sync doesn't
/// suggest it again (you can still add it yourself). Call inside a transaction.
pub async fn remove(db: &mut PgConnection, source_id: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE income_sources SET status = 'removed', decided_at = now() WHERE id = $1").bind(source_id).execute(&mut *db).await?;
    classifier::classify_range(db, None, None).await?;
    Ok(())
}

/// Everyone who has paid you and isn't on the list, for adding by hand: (payee, deposits, last one), newest first.
pub async fn unlisted(db: &mut PgConnection, today: NaiveDate) -> sqlx::Result<Vec<(String, usize, NaiveDate)>> {
    let listed: Vec<String> = sqlx::query_scalar("SELECT payee_normalized FROM income_sources WHERE status <> 'removed'").fetch_all(&mut *db).await?;
    let mut out: Vec<(String, usize, NaiveDate)> = deposits_by_payee(db, today)
        .await?
        .into_iter()
        .filter(|(p, _)| !listed.contains(p))
        .filter_map(|(p, d)| d.last().map(|l| (p.clone(), d.len(), l.posted_date)))
        .collect();
    out.sort_by_key(|x| std::cmp::Reverse(x.2));
    Ok(out)
}

/// Adds a payer you picked from your deposits, already confirmed. Call inside a transaction.
pub async fn add(db: &mut PgConnection, payee: &str, name: &str, category_id: Option<i64>, today: NaiveDate) -> Result<(), String> {
    let fail = |e: sqlx::Error| e.to_string();
    let deposits = deposits_by_payee(&mut *db, today).await.map_err(fail)?.remove(payee).ok_or("Pick who paid you from the list")?;
    let s = detect::summarize(&deposits).ok_or("Pick who paid you from the list")?;
    let name = if name.trim().is_empty() { payees::display(payee) } else { name.trim().chars().take(100).collect() };
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO income_sources (payee_normalized, name, cadence, typical_amount_cents, deposit_count, last_seen) VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (payee_normalized) DO UPDATE SET name = excluded.name, cadence = excluded.cadence, typical_amount_cents = excluded.typical_amount_cents,
           deposit_count = excluded.deposit_count, last_seen = excluded.last_seen
         RETURNING id",
    )
    .bind(payee)
    .bind(name)
    .bind(s.cadence)
    .bind(s.typical_amount_cents)
    .bind(s.deposit_count as i32)
    .bind(s.last_seen)
    .fetch_one(&mut *db)
    .await
    .map_err(fail)?;
    confirm(db, id, category_id).await
}

/// Income between two days.
pub async fn total_between(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<i64> {
    sqlx::query_scalar(&format!("SELECT coalesce(sum(coalesce(s.amount_cents, t.amount_cents)), 0)::bigint {INCOME_LINES}")).bind(from).bind(to).fetch_one(db).await
}

#[derive(Clone, Debug, Default)]
pub struct MonthIncome {
    pub month: NaiveDate,
    pub total: i64,
    pub paychecks: i64,
    pub interest: i64,
    pub dividends: i64,
    pub other: i64,
}

/// What counts as income, a line at a time: one row per transaction or split line, between $1 and $2.
pub const INCOME_LINES: &str = "FROM transactions t
         JOIN accounts a ON a.id = t.account_id
         LEFT JOIN transaction_splits s ON s.transaction_id = t.id
         LEFT JOIN categories c ON c.id = coalesce(s.category_id, t.category_id)
         WHERE NOT a.hidden
           -- In a retirement account only what it earns: a contribution or an employer's match is saving, not pay.
           AND (a.account_type <> 'retirement' OR t.kind = 'interest' OR c.key IN ('interest', 'dividends'))
           -- A split deposit counts its income lines, whatever the rest of it was.
           AND (CASE WHEN s.transaction_id IS NULL THEN t.kind IN ('income', 'interest') AND coalesce(c.kind, 'income') = 'income'
                ELSE c.kind = 'income' AND t.amount_cents > 0 END)
           AND t.posted_date BETWEEN $1 AND $2";

/// Each income category's total and deposit count in a month (None: not categorized).
pub async fn by_category(db: &mut PgConnection, month: NaiveDate) -> sqlx::Result<Vec<CategoryIncome>> {
    by_category_between(db, month, month_end(month)).await
}

/// One category's income, with the categories under it. One under two parents is in both, so only `own_cents` adds up to the total.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct CategoryIncome {
    pub category_id: Option<i64>,
    pub total_cents: i64,
    pub count: i64,
    /// Filed under this very category.
    pub own_cents: i64,
    pub own_count: i64,
}

/// The same between two dates, both included, biggest first.
pub async fn by_category_between(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<CategoryIncome>> {
    sqlx::query_as(&format!(
        "SELECT g.id AS category_id, sum(l.cents)::bigint AS total_cents, count(DISTINCT l.txn) AS count,
                coalesce(sum(l.cents) FILTER (WHERE g.own), 0)::bigint AS own_cents, count(DISTINCT l.txn) FILTER (WHERE g.own) AS own_count
         FROM (SELECT c.id AS category_id, t.id AS txn, coalesce(s.amount_cents, t.amount_cents) AS cents {INCOME_LINES}) l
         CROSS JOIN LATERAL (SELECT l.category_id AS id, true AS own UNION ALL SELECT p.parent_id, false FROM category_parents p WHERE p.category_id = l.category_id) g
         GROUP BY g.id ORDER BY sum(l.cents) DESC"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
}

/// Each category's income (None: uncategorized) in each month between two dates.
pub async fn by_month(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<(NaiveDate, Option<i64>, i64)>> {
    sqlx::query_as(&format!("SELECT date_trunc('month', t.posted_date)::date, c.id, sum(coalesce(s.amount_cents, t.amount_cents))::bigint {INCOME_LINES} GROUP BY 1, 2")).bind(from).bind(to).fetch_all(db).await
}

/// Every transaction and category that counts as income between two dates.
pub async fn counted(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<(Uuid, Option<i64>)>> {
    sqlx::query_as(&format!("SELECT DISTINCT t.id, c.id {INCOME_LINES}")).bind(from).bind(to).fetch_all(db).await
}

/// What each transaction adds to one income category in a month (a split: its lines there).
pub async fn category_lines(db: &mut PgConnection, categories: &[i64], month: NaiveDate) -> sqlx::Result<HashMap<Uuid, i64>> {
    let rows: Vec<(Uuid, i64)> =
        sqlx::query_as(&format!("SELECT t.id, sum(coalesce(s.amount_cents, t.amount_cents))::bigint {INCOME_LINES} AND c.id = ANY($3) GROUP BY 1"))
            .bind(month)
            .bind(month_end(month))
            .bind(categories)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().collect())
}

/// One category's income for each of the n months ending at end_month (oldest first).
pub async fn category_totals(db: &mut PgConnection, categories: &[i64], end_month: NaiveDate, n: i32) -> sqlx::Result<Vec<(NaiveDate, i64)>> {
    let start = add_months(end_month, -(n - 1));
    let by: HashMap<String, i64> = sqlx::query_as::<_, (String, i64)>(&format!(
        "SELECT to_char(t.posted_date, 'YYYY-MM'), sum(coalesce(s.amount_cents, t.amount_cents))::bigint {INCOME_LINES} AND c.id = ANY($3) GROUP BY 1"
    ))
    .bind(start)
    .bind(month_end(end_month))
    .bind(categories)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    Ok((0..n).map(|i| add_months(start, i)).map(|m| (m, by.get(&month_key(m)).copied().unwrap_or(0))).collect())
}

/// Who paid into one income category in a month: (payee, your name for them, cents, deposits), largest first.
pub async fn category_payers(db: &mut PgConnection, categories: &[i64], month: NaiveDate) -> sqlx::Result<Vec<(String, Option<String>, i64, i64)>> {
    sqlx::query_as(&format!(
        "SELECT t.payee_normalized, (SELECT display_name FROM payee_aliases al WHERE al.payee_normalized = t.payee_normalized),
                sum(coalesce(s.amount_cents, t.amount_cents))::bigint, count(DISTINCT t.id) {INCOME_LINES} AND c.id = ANY($3)
         GROUP BY 1 ORDER BY 3 DESC LIMIT 50"
    ))
    .bind(month)
    .bind(month_end(month))
    .bind(categories)
    .fetch_all(db)
    .await
}

/// The calendar years with any income, newest first.
pub async fn years(db: &mut PgConnection) -> sqlx::Result<Vec<i32>> {
    sqlx::query_scalar(&format!("SELECT DISTINCT extract(year FROM t.posted_date)::int {INCOME_LINES} ORDER BY 1 DESC"))
        .bind(NaiveDate::from_ymd_opt(1900, 1, 1))
        .bind(NaiveDate::from_ymd_opt(2200, 1, 1))
        .fetch_all(db)
        .await
}

/// What one payer paid into one category (None: not categorized) over a stretch of time.
#[derive(sqlx::FromRow)]
pub struct PayerTotal {
    pub payee: String,
    /// Your name for them: the one on the Income page, or the merchant's.
    pub name: Option<String>,
    pub category_id: Option<i64>,
    pub cents: i64,
    pub count: i64,
}

/// Everyone who paid you between two days, largest first.
pub async fn by_payer(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<PayerTotal>> {
    sqlx::query_as(&format!(
        "SELECT payee, coalesce((SELECT display_name FROM payee_aliases al WHERE al.payee_normalized = payee),
                  (SELECT i.name FROM income_sources i WHERE i.payee_normalized = payee AND i.status = 'confirmed'), single) AS name,
                category_id, cents, count
         FROM (SELECT t.payee_normalized AS payee, min(t.display_name) AS single, c.id AS category_id, sum(coalesce(s.amount_cents, t.amount_cents))::bigint AS cents,
                      count(DISTINCT t.id) AS count {INCOME_LINES} GROUP BY 1, 3) l
         ORDER BY cents DESC, payee"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
}

/// Income per month, split into paychecks, interest, dividends and other.
/// Counts income and interest from accounts you have not hidden. Refunds
/// and transfers are never income. A split counts each line's category.
pub async fn monthly(db: &mut PgConnection, end_month: NaiveDate, n: i32) -> sqlx::Result<Vec<MonthIncome>> {
    let start = add_months(end_month, -(n - 1));
    let mut out: BTreeMap<String, MonthIncome> = (0..n)
        .map(|i| {
            let m = add_months(start, i);
            (month_key(m), MonthIncome { month: m, ..Default::default() })
        })
        .collect();
    let rows: Vec<(String, String, i64)> = sqlx::query_as(&format!(
        "SELECT to_char(t.posted_date, 'YYYY-MM') AS month,
           CASE
             WHEN t.kind = 'interest' OR c.key = 'interest' THEN 'interest'
             WHEN c.key = 'dividends' THEN 'dividends'
             WHEN c.key = 'paycheck' OR EXISTS (
               SELECT 1 FROM income_sources i WHERE i.status = 'confirmed' AND i.category_id = c.id AND c.key IS NULL
             ) THEN 'paychecks'
             ELSE 'other'
           END AS bucket,
           sum(coalesce(s.amount_cents, t.amount_cents))::bigint AS cents
         {INCOME_LINES}
         GROUP BY 1, 2"
    ))
    .bind(start)
    .bind(month_end(end_month))
    .fetch_all(db)
    .await?;
    for (month, bucket, cents) in rows {
        let Some(m) = out.get_mut(&month) else { continue };
        match bucket.as_str() {
            "paychecks" => m.paychecks += cents,
            "interest" => m.interest += cents,
            "dividends" => m.dividends += cents,
            _ => m.other += cents,
        }
        m.total += cents;
    }
    Ok(out.into_values().collect())
}

/// The day your bank history starts: income from before it isn't here.
pub async fn history_from(db: &mut PgConnection) -> sqlx::Result<Option<NaiveDate>> {
    let days: Vec<(NaiveDate, i64)> = sqlx::query_as(
        "SELECT t.posted_date, count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE NOT a.hidden AND a.account_type IN ('checking', 'savings', 'hysa') GROUP BY 1 ORDER BY 1",
    )
    .fetch_all(db)
    .await?;
    Ok(crate::util::history_start(&days))
}

/// Average of complete months, and how many that was. A month your history (`since`) starts partway through isn't one.
/// It starts at the first month with real income (a tenth of the best one): before your main account's history begins
/// there's only the odd cent of interest. A month without any after that counts as nothing, like in Income by year.
pub fn average_monthly(months: &[MonthIncome], current_month: NaiveDate, since: Option<NaiveDate>) -> (i64, usize) {
    let partial = since.filter(|d| d.day() > 7).and_then(|d| d.with_day(1));
    let complete: Vec<i64> = months.iter().filter(|m| m.month < current_month && Some(m.month) != partial).map(|m| m.total).collect();
    let best = complete.iter().copied().max().unwrap_or(0);
    let counted: Vec<i64> = complete.into_iter().skip_while(|t| *t == 0 || *t * 10 < best).collect();
    if counted.is_empty() { (0, 0) } else { ((counted.iter().sum::<i64>() as f64 / counted.len() as f64).round() as i64, counted.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_average_starts_when_the_history_does() {
        let m = |month: u32, total| MonthIncome { month: NaiveDate::from_ymd_opt(2026, month, 1).unwrap(), total, ..Default::default() };
        let now = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        assert_eq!(average_monthly(&[m(8, 2), m(9, 11_100), m(10, 1_700_000), m(11, 1_500_000), m(12, 9_999_999)], now, None), (1_600_000, 2));
        assert_eq!(average_monthly(&[m(9, 400_000), m(10, 0), m(11, 11_000)], now, None), (137_000, 3), "lean and empty months after that still count");
        assert_eq!(average_monthly(&[m(12, 5)], now, None), (0, 0));
        let from = |day| NaiveDate::from_ymd_opt(2026, 10, day);
        assert_eq!(average_monthly(&[m(9, 0), m(10, 100_000), m(11, 300_000)], now, from(12)), (300_000, 1), "history starts mid-month");
        assert_eq!(average_monthly(&[m(9, 0), m(10, 100_000), m(11, 300_000)], now, from(1)), (200_000, 2));
    }
}
