//! The Transactions page list: filters, search, totals and paging.

use chrono::NaiveDate;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::models::{Category, TXN_ROW_SELECT, TxnRow};
use crate::money;
use crate::util::parse_iso_date;

pub const PAGE_SIZE: i64 = 100;
pub const KINDS: [&str; 7] = ["expense", "income", "transfer", "refund", "investment", "fee", "interest"];

/// Transactions without a category (after "WHERE ...", with t and a joined).
pub const UNCATEGORIZED: &str = " AND t.category_id IS NULL AND t.kind IN ('expense', 'refund', 'income') AND a.include_in_spending
                      AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)";
/// You said not to ask about it, or about its merchant.
pub const IGNORED: &str = "(t.review_ignored OR EXISTS (SELECT 1 FROM review_ignored_payees i WHERE i.payee_normalized = t.payee_normalized))";

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Params {
    /// Just this one, whatever else is asked for.
    pub id: Option<Uuid>,
    pub q: Option<String>,
    /// One id, or several with commas.
    pub account: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub min: Option<String>,
    pub max: Option<String>,
    /// In any of these ranges: "0-24.99,500-".
    pub amounts: Option<String>,
    pub status: Option<String>,
    /// Ids and "none" (uncategorized), as many as you like ("3,12,none"; "3x" is 3 without the ones under it), or "review" (uncategorized, without the ones you ignored).
    pub category: Option<String>,
    /// "1", with category "review": the ones you ignored instead.
    pub ignored: Option<String>,
    pub kind: Option<String>,
    /// "hide" leaves out buys, sells and money moved inside investment accounts.
    pub trades: Option<String>,
    /// Kinds to leave out: "transfer,refund".
    pub hide: Option<String>,
    /// "spending" or "income": only what those pages count, so a list opened from one adds up to its figure.
    pub counts: Option<String>,
    pub page: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    pub id: Option<Uuid>,
    pub q: Option<String>,
    pub accounts: Vec<Uuid>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub amounts: Vec<(Option<i64>, Option<i64>)>,
    pub status: Option<String>,
    /// In any of these, or without one if `uncategorized`.
    pub categories: Vec<i64>,
    /// Of those, the ones that don't bring the categories under them ("3x").
    pub alone: Vec<i64>,
    pub uncategorized: bool,
    pub review: bool,
    /// With `review`: the ones you ignored instead.
    pub ignored: bool,
    pub kind: Option<String>,
    pub hide_trades: bool,
    pub hide: Vec<String>,
    pub counts: Option<String>,
    pub page: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Totals {
    pub count: i64,
    pub inflow: i64,
    pub outflow: i64,
    /// Rows here only because you also filed them under this category; their money counts in their main one.
    pub elsewhere: i64,
}

fn dollars(s: Option<&str>) -> Option<i64> {
    s.filter(|v| !v.trim().is_empty()).and_then(|v| money::parse_dollars(v).ok()).map(i64::abs)
}

/// "25-100", "500-" or "-20": either end can be left open, and the wrong way round is put right.
fn range(s: &str) -> Option<(Option<i64>, Option<i64>)> {
    let (min, max) = s.split_once('-')?;
    match (dollars(Some(min)), dollars(Some(max))) {
        (None, None) => None,
        (Some(a), Some(b)) if a > b => Some((Some(b), Some(a))),
        r => Some(r),
    }
}

/// The amounts a search like "1850" or "6.68" means: without cents, any cents count.
fn amount_range(q: &str) -> Option<(i64, i64)> {
    let q = q.trim_start_matches(['-', '−', '+']);
    if !q.chars().all(|c| c.is_ascii_digit() || matches!(c, '$' | ',' | '.')) {
        return None;
    }
    let cents = money::parse_dollars(q).ok()?.checked_abs()?;
    Some((cents, if q.contains('.') { cents } else { cents.saturating_add(99) }))
}

fn category_id(s: &str) -> Option<i64> {
    Some(s).filter(|c| c.len() <= 9 && c.chars().all(|ch| ch.is_ascii_digit())).and_then(|c| c.parse().ok()).filter(|&c| c > 0)
}

impl Search {
    /// Filters are parsed leniently from the query string: bad values are ignored.
    pub fn new(p: &Params) -> Self {
        let category = p.category.as_deref().unwrap_or_default();
        if p.id.is_some() {
            return Search { id: p.id, page: 1, ..Default::default() };
        }
        Search {
            id: None,
            q: p.q.as_deref().map(|q| q.trim().chars().take(100).collect::<String>()).filter(|q| !q.is_empty()),
            accounts: p.account.as_deref().unwrap_or_default().split(',').filter_map(|a| Uuid::parse_str(a).ok()).take(200).collect(),
            status: p.status.clone().filter(|s| s == "pending" || s == "posted"),
            kind: p.kind.clone().filter(|k| KINDS.contains(&k.as_str())),
            review: category == "review",
            ignored: p.ignored.as_deref() == Some("1"),
            uncategorized: category.split(',').any(|c| c == "none"),
            categories: category.split(',').filter_map(category_id).take(200).collect(),
            alone: category.split(',').filter_map(|c| c.strip_suffix('x')).filter_map(category_id).take(200).collect(),
            counts: p.counts.clone().filter(|c| c == "spending" || c == "income"),
            hide: p.hide.as_deref().map(|h| KINDS.iter().filter(|k| h.split(',').any(|v| v == **k)).map(|k| k.to_string()).collect()).unwrap_or_default(),
            hide_trades: p.trades.as_deref() == Some("hide"),
            page: p.page.as_deref().and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).clamp(1, 10_000),
            from: p.from.as_deref().and_then(parse_iso_date),
            to: p.to.as_deref().and_then(parse_iso_date),
            min: dollars(p.min.as_deref()),
            max: dollars(p.max.as_deref()),
            amounts: p.amounts.as_deref().unwrap_or_default().split(',').filter_map(range).take(20).collect(),
        }
    }

    /// The same, with a category standing for the ones under it too.
    pub async fn with_children(db: &mut PgConnection, p: &Params) -> sqlx::Result<Self> {
        let mut s = Search::new(p);
        if !s.categories.is_empty() {
            s.categories = Category::with_children(db, &s.categories).await?;
        }
        s.categories.extend(&s.alone);
        Ok(s)
    }

    fn where_clause<'a>(&'a self, b: &mut QueryBuilder<'a, Postgres>) {
        // A hidden account's own page (or filtering by it) still lists what's in it.
        b.push(" WHERE (NOT a.hidden OR t.account_id = ANY(").push_bind(&self.accounts).push("))");
        if let Some(id) = self.id {
            b.push(" AND t.id = ").push_bind(id);
        }
        if !self.accounts.is_empty() {
            b.push(" AND t.account_id = ANY(").push_bind(&self.accounts).push(")");
        }
        if let Some(d) = self.from {
            b.push(" AND t.posted_date >= ").push_bind(d);
        }
        if let Some(d) = self.to {
            b.push(" AND t.posted_date <= ").push_bind(d);
        }
        if let Some(m) = self.min {
            b.push(" AND abs(t.amount_cents) >= ").push_bind(m);
        }
        if let Some(m) = self.max {
            b.push(" AND abs(t.amount_cents) <= ").push_bind(m);
        }
        if !self.amounts.is_empty() {
            b.push(" AND (false");
            for &(min, max) in &self.amounts {
                b.push(" OR abs(t.amount_cents) BETWEEN ").push_bind(min.unwrap_or(0)).push(" AND ").push_bind(max.unwrap_or(i64::MAX));
            }
            b.push(")");
        }
        if let Some(s) = &self.status {
            b.push(" AND t.pending = ").push_bind(s == "pending");
        }
        if let Some(k) = &self.kind {
            b.push(" AND t.kind = ").push_bind(k.as_str());
        }
        if self.hide_trades {
            b.push(" AND t.kind <> 'investment'");
        }
        if !self.hide.is_empty() {
            b.push(" AND t.kind <> ALL(").push_bind(&self.hide).push(")");
        }
        match self.counts.as_deref() {
            Some("spending") => {
                b.push(" AND a.include_in_spending AND (t.kind IN ('expense', 'fee', 'refund') OR EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id))");
            }
            Some(_) => {
                b.push(" AND (a.account_type <> 'retirement' OR t.kind = 'interest' OR EXISTS (SELECT 1 FROM categories ic WHERE ic.key IN ('interest', 'dividends')
                    AND (ic.id = t.category_id OR EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id AND s.category_id = ic.id)))) AND (t.kind IN ('income', 'interest') OR (t.amount_cents > 0 AND EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)))");
            }
            None => {}
        }
        if self.review {
            b.push(UNCATEGORIZED).push(if self.ignored { " AND " } else { " AND NOT " }).push(IGNORED);
        } else if self.uncategorized || !self.categories.is_empty() {
            // In any of the chosen categories. A split's own category_id is what it had before splitting; its lines decide.
            b.push(" AND ((t.category_id = ANY(").push_bind(&self.categories);
            b.push(") AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id))");
            b.push(" OR EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id AND s.category_id = ANY(").push_bind(&self.categories);
            b.push(")) OR (t.also_category_ids && ").push_bind(&self.categories);
            b.push(" AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id))");
            if self.uncategorized {
                b.push(" OR (true");
                if self.counts.is_some() {
                    b.push(" AND t.category_id IS NULL AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)");
                } else {
                    b.push(UNCATEGORIZED);
                }
                b.push(")");
            }
            b.push(")");
        }
        if let Some(q) = &self.q {
            // Matches the trigram index expression in the migration.
            let escaped = q.to_lowercase().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            b.push(" AND (");
            // "1850", "$1,850" or "6.68" also finds that amount, in or out.
            if let Some((from, to)) = amount_range(q) {
                b.push("abs(t.amount_cents) BETWEEN ").push_bind(from).push(" AND ").push_bind(to).push(" OR ");
            }
            b.push(
                "lower(t.description_raw || ' ' || coalesce(t.payee_raw, '') || ' ' || t.payee_normalized || ' ' || coalesce(t.memo, '') || ' ' || coalesce(t.note, '') || ' ' || coalesce(t.display_name, '') || ' ' || coalesce(al.display_name, '') || ' ' || coalesce(tr.name, '')) LIKE ",
            )
            .push_bind(format!("%{escaped}%"))
            .push(")");
        }
    }

    /// Every row, newest first.
    pub async fn all(&self, db: &mut PgConnection) -> sqlx::Result<Vec<TxnRow>> {
        let mut b = QueryBuilder::new(TXN_ROW_SELECT);
        self.where_clause(&mut b);
        b.push(" ORDER BY t.posted_date DESC, t.id");
        b.build_query_as().fetch_all(db).await
    }

    /// One page of rows, plus whether there are more.
    pub async fn rows(&self, db: &mut PgConnection) -> sqlx::Result<(Vec<TxnRow>, bool)> {
        let mut b = QueryBuilder::new(TXN_ROW_SELECT);
        self.where_clause(&mut b);
        b.push(" ORDER BY t.posted_date DESC, t.created_at DESC, t.id DESC OFFSET ")
            .push_bind((self.page - 1) * PAGE_SIZE)
            .push(" LIMIT ")
            .push_bind(PAGE_SIZE + 1);
        let mut rows: Vec<TxnRow> = b.build_query_as().fetch_all(db).await?;
        let more = rows.len() as i64 > PAGE_SIZE;
        rows.truncate(PAGE_SIZE as usize);
        Ok((rows, more))
    }

    pub async fn totals(&self, db: &mut PgConnection) -> sqlx::Result<Totals> {
        // Looking at some categories, a split counts only for its lines there, and a transaction whose main category is another not at all.
        let mut b = QueryBuilder::new(
            "SELECT count(*), coalesce(sum(greatest(x.cents, 0)), 0)::bigint, coalesce(sum(least(x.cents, 0)), 0)::bigint, count(*) FILTER (WHERE x.cents = 0 AND t.amount_cents <> 0)
             FROM transactions t JOIN accounts a ON a.id = t.account_id
             LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized LEFT JOIN trips tr ON tr.id = t.trip_id
             CROSS JOIN LATERAL (SELECT coalesce((SELECT sum(s.amount_cents) FROM transaction_splits s
                                                  WHERE s.transaction_id = t.id AND s.category_id = ANY(",
        );
        b.push_bind(&self.categories).push(")), CASE WHEN t.also_category_ids && ").push_bind(&self.categories);
        b.push(" AND NOT coalesce(t.category_id = ANY(").push_bind(&self.categories).push("), ").push_bind(self.uncategorized);
        b.push(") THEN 0 ELSE t.amount_cents END) AS cents) x");
        self.where_clause(&mut b);
        let (count, inflow, outflow, elsewhere): (i64, i64, i64, i64) = b.build_query_as().fetch_one(db).await?;
        Ok(Totals { count, inflow, outflow, elsewhere })
    }
}
