//! The Transactions page list: filters, search, totals and paging.

use chrono::NaiveDate;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::models::{TXN_ROW_SELECT, TxnRow};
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
    pub q: Option<String>,
    pub account: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub min: Option<String>,
    pub max: Option<String>,
    pub status: Option<String>,
    /// An id, "none" (uncategorized) or "review" (uncategorized, without the ones you ignored).
    pub category: Option<String>,
    pub kind: Option<String>,
    /// "hide" leaves out buys, sells and money moved inside investment accounts.
    pub trades: Option<String>,
    /// "spending" or "income": only what those pages count, so a list opened from one adds up to its figure.
    pub counts: Option<String>,
    pub page: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    pub q: Option<String>,
    pub account: Option<Uuid>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub status: Option<String>,
    pub category: Option<String>,
    pub kind: Option<String>,
    pub hide_trades: bool,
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

/// The amounts a search like "1850" or "6.68" means: without cents, any cents count.
fn amount_range(q: &str) -> Option<(i64, i64)> {
    let q = q.trim_start_matches(['-', '−', '+']);
    if !q.chars().all(|c| c.is_ascii_digit() || matches!(c, '$' | ',' | '.')) {
        return None;
    }
    let cents = money::parse_dollars(q).ok()?.checked_abs()?;
    Some((cents, if q.contains('.') { cents } else { cents.saturating_add(99) }))
}

impl Search {
    /// Filters are parsed leniently from the query string: bad values are ignored.
    pub fn new(p: &Params) -> Self {
        let category = p.category.clone().filter(|c| {
            c == "none" || c == "review" || (c.len() <= 9 && !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()) && !c.starts_with('0'))
        });
        Search {
            q: p.q.as_deref().map(|q| q.trim().chars().take(100).collect::<String>()).filter(|q| !q.is_empty()),
            account: p.account.as_deref().and_then(|a| Uuid::parse_str(a).ok()),
            status: p.status.clone().filter(|s| s == "pending" || s == "posted"),
            kind: p.kind.clone().filter(|k| KINDS.contains(&k.as_str())),
            category,
            counts: p.counts.clone().filter(|c| c == "spending" || c == "income"),
            hide_trades: p.trades.as_deref() == Some("hide"),
            page: p.page.as_deref().and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).clamp(1, 10_000),
            from: p.from.as_deref().and_then(parse_iso_date),
            to: p.to.as_deref().and_then(parse_iso_date),
            min: dollars(p.min.as_deref()),
            max: dollars(p.max.as_deref()),
        }
    }

    fn where_clause<'a>(&'a self, b: &mut QueryBuilder<'a, Postgres>) {
        b.push(" WHERE NOT a.hidden");
        if let Some(a) = self.account {
            b.push(" AND t.account_id = ").push_bind(a);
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
        if let Some(s) = &self.status {
            b.push(" AND t.pending = ").push_bind(s == "pending");
        }
        if let Some(k) = &self.kind {
            b.push(" AND t.kind = ").push_bind(k.as_str());
        }
        if self.hide_trades {
            b.push(" AND t.kind <> 'investment'");
        }
        match self.counts.as_deref() {
            Some("spending") => {
                b.push(" AND a.include_in_spending AND (t.kind IN ('expense', 'fee', 'refund') OR EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id))");
            }
            Some(_) => {
                b.push(" AND a.account_type <> 'retirement' AND (t.kind IN ('income', 'interest') OR (t.amount_cents > 0 AND EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)))");
            }
            None => {}
        }
        match self.category.as_deref() {
            Some("none") if self.counts.is_some() => {
                b.push(" AND t.category_id IS NULL AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)");
            }
            Some("none") => {
                b.push(UNCATEGORIZED);
            }
            Some("review") => {
                b.push(UNCATEGORIZED).push(" AND NOT ").push(IGNORED);
            }
            Some(c) => {
                let id: i64 = c.parse().unwrap_or(0);
                // A split's own category_id is what it had before splitting; its lines decide.
                b.push(" AND ((t.category_id = ").push_bind(id);
                b.push(" AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id))");
                b.push(" OR EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id AND s.category_id = ").push_bind(id);
                b.push(") OR ").push_bind(id).push(" = ANY(t.also_category_ids))");
            }
            None => {}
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
        // Looking at one category, a split counts only for its lines there, and a transaction whose main category is another not at all.
        let split_in = self.category.as_deref().and_then(|c| c.parse::<i64>().ok());
        let mut b = QueryBuilder::new(
            "SELECT count(*), coalesce(sum(greatest(x.cents, 0)), 0)::bigint, coalesce(sum(least(x.cents, 0)), 0)::bigint, count(*) FILTER (WHERE x.cents = 0 AND t.amount_cents <> 0)
             FROM transactions t JOIN accounts a ON a.id = t.account_id
             LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized LEFT JOIN trips tr ON tr.id = t.trip_id
             CROSS JOIN LATERAL (SELECT coalesce((SELECT sum(s.amount_cents) FROM transaction_splits s
                                                  WHERE s.transaction_id = t.id AND s.category_id = ",
        );
        b.push_bind(split_in).push("), CASE WHEN ").push_bind(split_in).push(" = ANY(t.also_category_ids) AND t.category_id IS DISTINCT FROM ").push_bind(split_in).push(" THEN 0 ELSE t.amount_cents END) AS cents) x");
        self.where_clause(&mut b);
        let (count, inflow, outflow, elsewhere): (i64, i64, i64, i64) = b.build_query_as().fetch_one(db).await?;
        Ok(Totals { count, inflow, outflow, elsewhere })
    }
}
