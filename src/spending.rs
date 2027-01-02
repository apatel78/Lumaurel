//! Spending = purchases and fees minus refunds, from accounts that count toward
//! spending and are not hidden, by posted date. Split transactions count each
//! split toward its own category. Transfers, income, interest and investment
//! activity are never spending. Shown as positive numbers.
//! Also the monthly limits you set (soft: going over is fine and nothing alerts you).

use std::collections::HashMap;

use chrono::NaiveDate;
use sqlx::PgConnection;

use crate::categorize::payees;
use crate::models::settings;
use crate::util::{add_months, month_end, month_key};

const LINES: &str = "SELECT coalesce(s.category_id, t.category_id) AS category_id,
         coalesce(s.amount_cents, t.amount_cents) AS amount_cents,
         t.posted_date, t.payee_normalized, t.id AS transaction_id
  FROM transactions t
  JOIN accounts a ON a.id = t.account_id
  LEFT JOIN transaction_splits s ON s.transaction_id = t.id
  LEFT JOIN categories c ON c.id = coalesce(s.category_id, t.category_id)
  WHERE a.include_in_spending AND NOT a.hidden
    -- Only expense categories are spending. A split counts line by line: a paycheck's
    -- refund line but not its pay, a purchase's goods but not the part that was a transfer.
    AND coalesce(c.kind, 'expense') = 'expense'
    AND (s.transaction_id IS NOT NULL OR t.kind IN ('expense', 'fee', 'refund'))
    AND t.posted_date BETWEEN $1 AND $2";

#[derive(Clone, Debug)]
pub struct CategorySpend {
    pub category_id: Option<i64>,
    /// With the categories under it. One under two parents is in both, so only `own_cents` adds up to the total.
    pub spent_cents: i64,
    pub count: i64,
    /// Filed under this very category.
    pub own_cents: i64,
    pub own_count: i64,
}

#[derive(Clone, Debug)]
pub struct Merchant {
    pub payee: String,
    pub name: String,
    pub spent_cents: i64,
    pub count: i64,
}

/// Which spending monthly_totals adds up.
#[derive(Clone, Copy, Debug)]
pub enum Filter<'a> {
    All,
    Categories(&'a [i64]),
    /// All but these (0: uncategorized).
    Except(&'a [i64]),
}

/// month is the first day of a month.
pub async fn by_category(db: &mut PgConnection, month: NaiveDate) -> sqlx::Result<Vec<CategorySpend>> {
    by_category_between(db, month, month_end(month), &[]).await
}

/// Each category's spending between two dates, both included, biggest first. `except`: leaves out what's filed under these (0: uncategorized).
pub async fn by_category_between(db: &mut PgConnection, from: NaiveDate, to: NaiveDate, except: &[i64]) -> sqlx::Result<Vec<CategorySpend>> {
    let rows: Vec<(Option<i64>, i64, i64, i64, i64)> = sqlx::query_as(&format!(
        "SELECT g.id, (-sum(l.amount_cents))::bigint, count(DISTINCT l.transaction_id),
                coalesce(-sum(l.amount_cents) FILTER (WHERE g.own), 0)::bigint, count(DISTINCT l.transaction_id) FILTER (WHERE g.own)
         FROM ({LINES}) l
         CROSS JOIN LATERAL (SELECT l.category_id AS id, true AS own UNION ALL SELECT p.parent_id, false FROM category_parents p WHERE p.category_id = l.category_id) g
         WHERE coalesce(l.category_id, 0) <> ALL($3) GROUP BY g.id ORDER BY -sum(l.amount_cents) DESC"
    ))
    .bind(from)
    .bind(to)
    .bind(except)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(category_id, spent_cents, count, own_cents, own_count)| CategorySpend { category_id, spent_cents, count, own_cents, own_count })
        .collect())
}

/// Total spending between two dates, both included, without what's filed under `except` (0: uncategorized).
pub async fn total_between(db: &mut PgConnection, from: NaiveDate, to: NaiveDate, except: &[i64]) -> sqlx::Result<i64> {
    sqlx::query_scalar(&format!("SELECT coalesce(-sum(amount_cents), 0)::bigint FROM ({LINES}) l WHERE coalesce(category_id, 0) <> ALL($3)")).bind(from).bind(to).bind(except).fetch_one(db).await
}

type Budgets = std::collections::BTreeMap<String, Option<i64>>;

async fn monthly_budgets(db: &mut PgConnection) -> sqlx::Result<Budgets> {
    Ok(settings::get(db, "monthly_budgets").await?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
}

/// What you wanted to spend in all that month: the latest amount set for it or before.
pub async fn monthly_budget(db: &mut PgConnection, month: NaiveDate) -> sqlx::Result<Option<i64>> {
    let key = month.format("%Y-%m").to_string();
    Ok(monthly_budgets(db).await?.range(..=key).next_back().and_then(|(_, v)| *v))
}

/// From this month on (None removes it).
pub async fn set_monthly_budget(db: &mut PgConnection, month: NaiveDate, cents: Option<i64>) -> sqlx::Result<()> {
    let mut all = monthly_budgets(db).await?;
    all.insert(month.format("%Y-%m").to_string(), cents);
    settings::set(db, "monthly_budgets", &serde_json::json!(all)).await
}

/// What each transaction adds to these categories' spending in a month (a split: its lines there).
pub async fn category_lines(db: &mut PgConnection, categories: &[i64], month: NaiveDate) -> sqlx::Result<HashMap<uuid::Uuid, i64>> {
    let rows: Vec<(uuid::Uuid, i64)> =
        sqlx::query_as(&format!("SELECT transaction_id, sum(amount_cents)::bigint FROM ({LINES}) l WHERE category_id = ANY($3) GROUP BY 1"))
            .bind(month)
            .bind(month_end(month))
            .bind(categories)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().collect())
}

/// Each category's spending (None: uncategorized) in each month between two dates.
pub async fn by_month(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<(NaiveDate, Option<i64>, i64)>> {
    sqlx::query_as(&format!("SELECT date_trunc('month', posted_date)::date, category_id, (-sum(amount_cents))::bigint FROM ({LINES}) l GROUP BY 1, 2")).bind(from).bind(to).fetch_all(db).await
}

/// Every transaction and category that counts as spending between two dates.
pub async fn counted(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<(uuid::Uuid, Option<i64>)>> {
    sqlx::query_as(&format!("SELECT DISTINCT transaction_id, category_id FROM ({LINES}) l")).bind(from).bind(to).fetch_all(db).await
}

/// Total spending for each of the n months ending at end_month (oldest first).
pub async fn monthly_totals(db: &mut PgConnection, end_month: NaiveDate, n: i32, filter: Filter<'_>) -> sqlx::Result<Vec<(NaiveDate, i64)>> {
    let start = add_months(end_month, -(n - 1));
    let clause = match filter {
        Filter::All => "",
        Filter::Categories(_) => " WHERE category_id = ANY($3)",
        Filter::Except(_) => " WHERE coalesce(category_id, 0) <> ALL($3)",
    };
    let sql = format!("SELECT to_char(posted_date, 'YYYY-MM'), (-sum(amount_cents))::bigint FROM ({LINES}) l{clause} GROUP BY 1");
    let mut q = sqlx::query_as::<_, (String, i64)>(&sql).bind(start).bind(month_end(end_month));
    if let Filter::Categories(ids) | Filter::Except(ids) = filter {
        q = q.bind(ids);
    }
    let by: HashMap<String, i64> = q.fetch_all(db).await?.into_iter().collect();
    Ok((0..n)
        .map(|i| {
            let m = add_months(start, i);
            (m, by.get(&month_key(m)).copied().unwrap_or(0))
        })
        .collect())
}

/// Where the money in these categories went: totals by merchant.
pub async fn merchants(db: &mut PgConnection, categories: &[i64], month: NaiveDate) -> sqlx::Result<Vec<Merchant>> {
    let rows: Vec<(String, i64, i64, Option<String>)> = sqlx::query_as(&format!(
        "SELECT payee_normalized, (-sum(amount_cents))::bigint, count(DISTINCT transaction_id),
                (SELECT display_name FROM payee_aliases al WHERE al.payee_normalized = l.payee_normalized) FROM ({LINES}) l
         WHERE category_id = ANY($3) GROUP BY payee_normalized ORDER BY -sum(amount_cents) DESC LIMIT 50"
    ))
    .bind(month)
    .bind(month_end(month))
    .bind(categories)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(payee, spent_cents, count, name)| Merchant { name: name.unwrap_or_else(|| payees::display(&payee)), payee, spent_cents, count })
        .collect())
}

/// The first day there's anything on record in the accounts that count.
pub async fn history_from(db: &mut PgConnection) -> sqlx::Result<Option<NaiveDate>> {
    let days: Vec<(NaiveDate, i64)> =
        sqlx::query_as("SELECT t.posted_date, count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE NOT a.hidden AND a.include_in_spending GROUP BY 1 ORDER BY 1").fetch_all(db).await?;
    Ok(crate::util::history_start(&days))
}

/// The calendar years with spending in them, newest first.
pub async fn years(db: &mut PgConnection) -> sqlx::Result<Vec<i32>> {
    sqlx::query_scalar(&format!("SELECT DISTINCT extract(year FROM posted_date)::int FROM ({LINES}) l ORDER BY 1 DESC"))
        .bind(NaiveDate::from_ymd_opt(1900, 1, 1))
        .bind(NaiveDate::from_ymd_opt(2200, 1, 1))
        .fetch_all(db)
        .await
}

/// Everywhere the money went between two dates, by merchant and category, biggest first.
pub async fn by_merchant(db: &mut PgConnection, from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<(Option<i64>, Merchant)>> {
    let rows: Vec<(String, Option<i64>, i64, i64, Option<String>)> = sqlx::query_as(&format!(
        "SELECT payee_normalized, category_id, (-sum(amount_cents))::bigint, count(DISTINCT transaction_id),
                coalesce((SELECT display_name FROM payee_aliases al WHERE al.payee_normalized = l.payee_normalized),
                         (SELECT min(t.display_name) FROM transactions t WHERE t.id = ANY(array_agg(l.transaction_id)))) FROM ({LINES}) l
         GROUP BY payee_normalized, category_id ORDER BY -sum(amount_cents) DESC, payee_normalized"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(payee, category_id, spent_cents, count, name)| (category_id, Merchant { name: name.unwrap_or_else(|| payees::display(&payee)), payee, spent_cents, count }))
        .collect())
}

/// The limit in force for each category in a month (newest row on or before it).
pub async fn limits_for(db: &mut PgConnection, month: NaiveDate) -> sqlx::Result<HashMap<i64, i64>> {
    let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT DISTINCT ON (category_id) category_id, monthly_limit_cents FROM budgets
         WHERE effective_from <= $1 ORDER BY category_id, effective_from DESC",
    )
    .bind(month)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().filter_map(|(id, c)| c.map(|c| (id, c))).collect())
}

/// The categories you picked for Overview, by id with 0 for uncategorized. None picked: it shows the biggest.
pub async fn featured(db: &mut PgConnection) -> sqlx::Result<Vec<i64>> {
    Ok(settings::get(db, FEATURED).await?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
}

pub async fn set_featured(db: &mut PgConnection, ids: &[i64]) -> sqlx::Result<()> {
    settings::set(db, FEATURED, &serde_json::json!(ids)).await
}

const FEATURED: &str = "featured_categories";

/// Sets a category's limit from a month on (None removes it from then on).
pub async fn set_limit(db: &mut PgConnection, category_id: i64, month: NaiveDate, cents: Option<i64>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO budgets (category_id, effective_from, monthly_limit_cents, created_at) VALUES ($1, $2, $3, now())
         ON CONFLICT (category_id, effective_from) DO UPDATE SET monthly_limit_cents = excluded.monthly_limit_cents",
    )
    .bind(category_id)
    .bind(month)
    .bind(cents)
    .execute(db)
    .await?;
    Ok(())
}
