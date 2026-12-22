//! JSON for the React app (web/). Read-only views of the same data the
//! server-rendered pages use; owner-only, same as those pages.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::Json;
use chrono::{Datelike, Duration, NaiveDate};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::core::*;
use crate::categorize::classifier;
use crate::investments::performance;
use crate::investments::report;
use crate::ledger::search::{Params, Search};
use crate::models::{last_sync_success, Account, Category, TxnRow};
use crate::state::AppState;
use crate::util::{month_end, month_start, parse_month};
use crate::{income, spending, ui};

#[derive(Serialize)]
struct AccountJson {
    id: Uuid,
    name: String,
    institution: Option<String>,
    group: &'static str,
    group_label: &'static str,
    type_label: &'static str,
    balance_cents: Option<i64>,
    stale: bool,
    is_manual: bool,
}

#[derive(Serialize)]
pub(super) struct TxnJson {
    id: Uuid,
    date: NaiveDate,
    title: String,
    description: String,
    /// The same in readable capitals, for lists.
    text: String,
    account: String,
    institution: String,
    amount_cents: i64,
    pending: bool,
    kind: String,
    category_id: Option<i64>,
    needs_review: bool,
    split_count: i64,
    /// The cleaned-up merchant (what "rename every one" applies to); empty when unknown.
    merchant: String,
    /// Some: you renamed this one; alias: you renamed the merchant.
    display_name: Option<String>,
    alias: Option<String>,
    trip_id: Option<i64>,
    trip_name: Option<String>,
    category_locked: bool,
    note: Option<String>,
}

pub(super) fn txn_json(t: &TxnRow) -> TxnJson {
    TxnJson {
        id: t.id,
        date: t.posted_date,
        title: t.title(),
        description: t.description_raw.clone(),
        text: t.text(),
        account: t.account_name.clone(),
        institution: t.account_institution.clone(),
        amount_cents: t.amount_cents,
        pending: t.pending,
        kind: t.kind.clone(),
        category_id: t.category_id,
        needs_review: t.category_id.is_none() && t.split_count == 0 && matches!(t.kind.as_str(), "expense" | "refund" | "income"),
        split_count: t.split_count,
        merchant: t.payee(),
        display_name: t.display_name.clone(),
        alias: t.alias.clone(),
        trip_id: t.trip_id,
        trip_name: t.trip_name.clone(),
        category_locked: t.category_locked,
        note: t.note.clone(),
    }
}

#[derive(serde::Deserialize, Default)]
pub struct OverviewQuery {
    pub month: Option<String>,
    /// Investment period key (1M, 3M, YTD, 1Y, ALL); defaults to 1Y.
    pub p: Option<String>,
}

/// GET /api/v1/overview?month=YYYY-MM — everything the Overview screen shows.
pub async fn overview(State(st): State<AppState>, ctx: Ctx, Query(q): Query<OverviewQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let today = ctx.today;
    let this_month = month_start(today);
    let month = q.month.as_deref().and_then(parse_month).map(month_start).filter(|m| *m <= this_month).unwrap_or(this_month);
    let as_of = if month == this_month { today } else { month_end(month) };

    let accounts = Account::visible(&mut conn).await?;
    let cats = Category::all(&mut conn).await?;
    let total = |groups: &[&str]| accounts.iter().filter(|a| groups.contains(&a.group())).filter_map(|a| a.display_cents()).sum::<i64>();
    let cash = total(&["cash"]);
    let invested = total(&["investments", "hsa"]);
    let debt = total(&["credit", "loans"]);

    // Month: income, spending by category, soft limits.
    let spend = spending::by_category(&mut conn, month).await?;
    let spent: i64 = spend.iter().map(|s| s.spent_cents).sum();
    let earned = income::sources::monthly(&mut conn, month, 1).await?.first().map(|m| m.total).unwrap_or(0);
    let limits = spending::limits_for(&mut conn, month).await?;
    let by_category: Vec<Value> = spend
        .iter()
        .map(|s| json!({ "category_id": s.category_id, "spent_cents": s.spent_cents, "count": s.count, "limit_cents": s.category_id.and_then(|id| limits.get(&id)) }))
        .collect();
    let prev = spending::by_category(&mut conn, crate::util::add_months(month, -1)).await?;
    let prev_spent: i64 = prev.iter().map(|s| s.spent_cents).sum();
    let budget = spending::monthly_budget(&mut conn, month).await?;

    // Investments.
    let invest_ids: Vec<Uuid> = accounts.iter().filter(|a| a.investment()).map(|a| a.id).collect();
    let investments = if invest_ids.is_empty() {
        Value::Null
    } else {
        // Home shows the last year unless asked; looking at it doesn't change the period Investments remembers.
        let period = match q.p.as_deref() {
            Some(p) => report::period(&mut conn, Some(p), None, None).await?,
            None => report::Period { key: "1Y".into(), from: None, to: None },
        };
        let group = report::performance(&mut conn, &invest_ids, &period, today).await?;
        let holdings = report::holdings(&mut conn, &invest_ids, group.perf.start).await?;
        let mut alloc: HashMap<String, i64> = HashMap::new();
        for h in &holdings {
            *alloc.entry(h.security_type.clone()).or_default() += h.value_cents;
        }
        let mut alloc: Vec<(String, i64)> = alloc.into_iter().collect();
        alloc.sort_by_key(|a| std::cmp::Reverse(a.1));
        json!({
            "period": period.key,
            "value_cents": group.perf.end_value,
            "gain_cents": group.perf.gain,
            "contributions_cents": group.perf.contributions,
            "return_rate": group.perf.return_rate,
            "allocation": alloc.iter().map(|(k, v)| json!({ "type": k, "value_cents": v })).collect::<Vec<_>>(),
            "holdings": holdings.iter().map(|h| json!({
                "symbol": h.symbol, "name": h.name, "type": h.security_type, "value_cents": h.value_cents,
                "cost_basis_cents": h.cost_basis_cents, "accounts": h.accounts,
            })).collect::<Vec<_>>(),
            "accounts": accounts.iter().filter(|a| a.investment()).map(|a| {
                let p = group.per_account.get(&a.id);
                json!({ "id": a.id, "name": a.name(), "balance_cents": a.display_cents(), "gain_cents": p.map(|p| p.gain) })
            }).collect::<Vec<_>>(),
        })
    };

    let (net_worth, net_worth_since) = net_worth_series(&mut conn, &accounts, &invest_ids, today).await?;
    let upcoming = crate::recurring::upcoming(&mut conn, today).await?;
    let (recent, _) = Search::new(&Params::default()).rows(&mut conn).await?;
    let uncategorized = classifier::uncategorized_count(&mut conn).await?;
    let last_sync = last_sync_success(&mut conn).await?;

    Ok(Json(json!({
        "today": today,
        "month": { "start": month, "label": ui::month_label(month), "current": month == this_month, "as_of": as_of,
                   "days_in_month": month_end(month).day(), "day": if month == this_month { today.day() } else { month_end(month).day() },
                   "income_cents": earned, "spent_cents": spent, "prev_spent_cents": prev_spent, "budget_cents": budget, "by_category": by_category },
        // Every visible account, "other" ones (a house, a car) included, the same as the net worth chart.
        "totals": { "net_worth_cents": accounts.iter().filter_map(|a| a.balance_cents).sum::<i64>(), "cash_cents": cash, "invested_cents": invested, "debt_cents": debt },
        "accounts": accounts.iter().map(|a| AccountJson {
            id: a.id, name: a.name(), institution: Some(a.institution.clone()).filter(|s| !s.is_empty()), group: a.group(),
            group_label: crate::models::group_label(a.group()), type_label: a.type_label(), balance_cents: a.display_cents(), stale: a.stale(chrono::Utc::now()), is_manual: a.is_manual,
        }).collect::<Vec<_>>(),
        "categories": cats.iter().map(|c| json!({ "id": c.id, "key": c.key, "name": c.name, "kind": c.kind, "color": c.color, "icon": c.icon, "archived": c.archived })).collect::<Vec<_>>(),
        "net_worth": net_worth.iter().map(|(d, c)| json!([d, c])).collect::<Vec<_>>(),
        // Before this day some of it is an assumption (investments held flat), so changes are counted from here.
        "net_worth_since": net_worth_since,
        "investments": investments,
        "upcoming": upcoming,
        "recent": recent.iter().take(50).map(txn_json).collect::<Vec<_>>(),
        "uncategorized": uncategorized,
        "last_sync": last_sync,
        "last_sync_label": ui::time_label(last_sync, ctx.tz),
        "sync_running": sync_running(&mut conn).await?,
    }))
    .into_response())
}

/// Whether a sync or history download is going right now (started from any tab, device or the
/// daily job), so a page opened or reloaded mid-sync can say so. A run that never finished
/// stops counting once the runner would treat it as abandoned.
async fn sync_running(conn: &mut sqlx::PgConnection) -> sqlx::Result<bool> {
    // Based on the per-connection claims the runner holds (and refreshes) while it works.
    crate::sync::runner::sync_running(conn).await
}

/// GET /api/v1/sidebar — just what the sidebar shows (for the server-rendered settings pages).
pub async fn sidebar(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let accounts = Account::visible(&mut conn).await?;
    let uncategorized = classifier::uncategorized_count(&mut conn).await?;
    let last_sync = last_sync_success(&mut conn).await?;
    Ok(Json(json!({
        "accounts": accounts.iter().map(|a| AccountJson {
            id: a.id, name: a.name(), institution: Some(a.institution.clone()).filter(|s| !s.is_empty()), group: a.group(),
            group_label: crate::models::group_label(a.group()), type_label: a.type_label(), balance_cents: a.display_cents(), stale: a.stale(chrono::Utc::now()), is_manual: a.is_manual,
        }).collect::<Vec<_>>(),
        "uncategorized": uncategorized,
        "last_sync_label": ui::time_label(last_sync, ctx.tz),
        "sync_running": sync_running(&mut conn).await?,
    }))
    .into_response())
}

/// GET /api/v1/transactions — same filters as the Transactions page.
pub async fn transactions(State(st): State<AppState>, Query(p): Query<Params>) -> Res {
    let mut conn = st.db.acquire().await?;
    let search = Search::new(&p);
    let (rows, more) = search.rows(&mut conn).await?;
    let totals = search.totals(&mut conn).await?;
    Ok(Json(json!({
        "rows": rows.iter().map(txn_json).collect::<Vec<_>>(),
        "more": more,
        "count": totals.count,
        "inflow_cents": totals.inflow,
        "outflow_cents": totals.outflow,
    }))
    .into_response())
}

/// Daily net worth for the last year. Investment accounts use their balance
/// history; everything else is walked back from today's balance using the
/// transactions posted since (balances keep the provider's sign).
async fn net_worth_series(conn: &mut sqlx::PgConnection, accounts: &[Account], invest_ids: &[Uuid], today: NaiveDate) -> sqlx::Result<(Vec<(NaiveDate, i64)>, NaiveDate)> {
    // Only as far back as there's anything on record.
    let first: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT least((SELECT min(posted_date) FROM transactions), (SELECT min(as_of_date) FROM balance_snapshots))",
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut start = first.unwrap_or(today).max(today - Duration::days(365)).min(today - Duration::days(1));
    let other: Vec<&Account> = accounts.iter().filter(|a| !a.investment() && a.balance_cents.is_some()).collect();
    let other_ids: Vec<Uuid> = other.iter().map(|a| a.id).collect();
    let now_other: i64 = other.iter().filter_map(|a| a.balance_cents).sum();
    // One old transaction in a small account doesn't make a year of history: start when most of the money has some.
    let firsts: HashMap<Uuid, NaiveDate> = sqlx::query_as("SELECT account_id, min(posted_date) FROM transactions WHERE account_id = ANY($1) GROUP BY 1")
        .bind(&other_ids)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
    let known: Vec<(NaiveDate, i64)> =
        other.iter().filter(|a| !a.is_manual).filter_map(|a| Some((*firsts.get(&a.id)?, a.balance_cents.unwrap_or(0).abs()))).collect();
    if let Some(d) = mostly_known_from(known) {
        start = start.max(d.min(today - Duration::days(1)));
    }
    let daily: Vec<(NaiveDate, i64)> = sqlx::query_as(
        "SELECT posted_date, sum(amount_cents)::bigint FROM transactions
         WHERE account_id = ANY($1) AND NOT pending AND posted_date > $2 GROUP BY 1 ORDER BY 1",
    )
    .bind(&other_ids)
    .bind(start)
    .fetch_all(&mut *conn)
    .await?;
    let flows: HashMap<NaiveDate, i64> = daily.into_iter().collect();
    let series_by = report::value_series(&mut *conn, invest_ids).await?;
    let lists: Vec<&performance::Series> = series_by.values().collect();
    let invest = performance::combine(&lists);
    let invest_now: i64 = accounts.iter().filter(|a| a.investment()).filter_map(|a| a.balance_cents).sum();

    let mut out = vec![];
    let mut bal = now_other;
    let mut d = today;
    while d >= start {
        // Before the first snapshot, hold the earliest known value flat.
        let inv = performance::value_on(&invest, d).or_else(|| invest.first().map(|(_, v)| *v)).unwrap_or(invest_now);
        out.push((d, bal + inv));
        bal -= flows.get(&d).copied().unwrap_or(0);
        d -= Duration::days(1);
    }
    out.reverse();
    let held: Vec<(NaiveDate, i64)> = series_by.values().filter_map(|s| Some((s.first()?.0, s.last()?.1.abs()))).collect();
    let since = mostly_known_from(held).map_or(start, |d| d.max(start));
    Ok((out, since))
}

/// The day by which accounts holding at least half the money have records: (first day on record, balance) of each.
fn mostly_known_from(mut accounts: Vec<(NaiveDate, i64)>) -> Option<NaiveDate> {
    let total: i64 = accounts.iter().map(|a| a.1).sum();
    accounts.sort();
    let mut have = 0;
    accounts.into_iter().find(|(_, cents)| {
        have += cents;
        have * 2 >= total
    }).map(|(d, _)| d)
}
