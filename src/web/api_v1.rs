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
    /// A bank source still brings it.
    connected: bool,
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
    account_type: String,
    amount_cents: i64,
    pending: bool,
    kind: String,
    category_id: Option<i64>,
    also_category_ids: Vec<i64>,
    merchant_rule: Option<i64>,
    merchant_rule_category: Option<i64>,
    needs_review: bool,
    split_count: i64,
    /// The cleaned-up merchant (what "rename every one" applies to); empty when unknown.
    merchant: String,
    /// Some: you renamed this one; alias: you renamed the merchant.
    display_name: Option<String>,
    alias: Option<String>,
    trip_id: Option<i64>,
    trip_name: Option<String>,
    by_hand: bool,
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
        account_type: t.account_type.clone(),
        amount_cents: t.amount_cents,
        pending: t.pending,
        kind: t.kind.clone(),
        category_id: t.category_id,
        also_category_ids: t.also_category_ids.clone(),
        merchant_rule: t.merchant_rule,
        merchant_rule_category: t.merchant_rule_category,
        needs_review: !t.ignored && t.category_id.is_none() && t.split_count == 0 && matches!(t.kind.as_str(), "expense" | "refund" | "income"),
        split_count: t.split_count,
        merchant: t.payee(),
        display_name: t.display_name.clone(),
        alias: t.alias.clone(),
        trip_id: t.trip_id,
        trip_name: t.trip_name.clone(),
        by_hand: t.by_hand,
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

    let (closed, accounts): (Vec<Account>, Vec<Account>) = Account::all(&mut conn).await?.into_iter().filter(|a| !a.hidden).partition(|a| a.closed_on.is_some());
    let cats = Category::all(&mut conn).await?;
    let total = |groups: &[&str]| accounts.iter().filter(|a| groups.contains(&a.group())).filter_map(|a| a.display_cents()).sum::<i64>();
    let cash = total(&["cash"]);
    let invested = total(&["investments", "hsa"]);
    let debt = total(&["credit", "loans"]);

    // Month: income, spending by category, soft limits.
    let spend = spending::by_category(&mut conn, month).await?;
    let spent: i64 = spend.iter().map(|s| s.own_cents).sum();
    let earned = income::sources::monthly(&mut conn, month, 1).await?.first().map(|m| m.total).unwrap_or(0);
    let limits = spending::limits_for(&mut conn, month).await?;
    let by_category: Vec<Value> = spend
        .iter()
        .map(|s| json!({ "category_id": s.category_id, "spent_cents": s.spent_cents, "count": s.count, "limit_cents": s.category_id.and_then(|id| limits.get(&id)) }))
        .collect();
    let budget = spending::monthly_budget(&mut conn, month).await?;

    // One deleted or archived since isn't shown any more.
    let featured: Vec<Option<i64>> = spending::featured(&mut conn)
        .await?
        .into_iter()
        .filter(|id| *id == 0 || cats.iter().any(|c| c.id == *id && c.kind == "expense" && !c.archived))
        .map(|id| (id != 0).then_some(id))
        .collect();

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

    let (net_worth, net_worth_since) = net_worth_series(&mut conn, &accounts, &closed, &invest_ids, today).await?;
    let mut upcoming = crate::recurring::upcoming(&mut conn, today, ctx.tz).await?;
    upcoming.truncate(8);
    let (recent, _) = Search::new(&Params::default()).rows(&mut conn).await?;
    let uncategorized = classifier::uncategorized_count(&mut conn).await?;
    let last_sync = last_sync_success(&mut conn).await?;

    Ok(Json(json!({
        "today": today,
        "month": { "start": month, "label": ui::month_label(month), "current": month == this_month, "as_of": as_of,
                   "days_in_month": month_end(month).day(), "day": if month == this_month { today.day() } else { month_end(month).day() },
                   "income_cents": earned, "spent_cents": spent, "budget_cents": budget, "by_category": by_category, "limits": limits },
        "featured": featured,
        // Every visible account, "other" ones (a house, a car) included, the same as the net worth chart.
        "totals": { "net_worth_cents": accounts.iter().filter_map(|a| a.balance_cents).sum::<i64>(), "cash_cents": cash, "invested_cents": invested, "debt_cents": debt },
        "accounts": accounts.iter().map(|a| AccountJson {
            id: a.id, name: a.name(), institution: Some(a.institution.clone()).filter(|s| !s.is_empty()), group: a.group(),
            group_label: crate::models::group_label(a.group()), type_label: a.type_label(), balance_cents: a.display_cents(), stale: a.stale(chrono::Utc::now()), is_manual: a.is_manual,
            connected: a.provider.is_some() || a.other_provider.is_some(),
        }).collect::<Vec<_>>(),
        "categories": cats.iter().map(|c| json!({ "id": c.id, "key": c.key, "name": c.name, "kind": c.kind, "color": c.color, "icon": c.icon, "archived": c.archived, "parent_ids": c.parent_ids })).collect::<Vec<_>>(),
        "net_worth": net_worth.iter().map(|(d, c)| json!([d, c])).collect::<Vec<_>>(),
        // Before this day some of it is an assumption (investments held flat), so changes are counted from here.
        "net_worth_since": net_worth_since,
        "investments": investments,
        "upcoming": upcoming,
        "recent": recent.iter().take(50).map(txn_json).collect::<Vec<_>>(),
        "uncategorized": uncategorized,
        "last_sync_label": ui::time_label(last_sync, ctx.tz),
        "sync_running": crate::sync::runner::sync_running(&mut conn).await?,
        "attention": attention(&mut conn).await?,
        "sample": crate::demo::is_sample(&mut conn).await?,
    }))
    .into_response())
}

/// Banks that need you (sign in again, a new setup token), for the sidebar and Overview.
async fn attention(conn: &mut sqlx::PgConnection) -> sqlx::Result<Vec<String>> {
    let links = super::settings::banks::links(conn).await?;
    Ok(super::settings::banks::attention(&links, chrono::Utc::now()))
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
            connected: a.provider.is_some() || a.other_provider.is_some(),
        }).collect::<Vec<_>>(),
        "uncategorized": uncategorized,
        "last_sync_label": ui::time_label(last_sync, ctx.tz),
        "sync_running": crate::sync::runner::sync_running(&mut conn).await?,
        "attention": attention(&mut conn).await?,
        "sample": crate::demo::is_sample(&mut conn).await?,
    }))
    .into_response())
}

/// GET /api/v1/transactions — same filters as the Transactions page.
pub async fn transactions(State(st): State<AppState>, Query(p): Query<Params>) -> Res {
    let mut conn = st.db.acquire().await?;
    let search = Search::with_children(&mut conn, &p).await?;
    let (rows, more) = search.rows(&mut conn).await?;
    let totals = search.totals(&mut conn).await?;
    Ok(Json(json!({
        "rows": rows.iter().map(txn_json).collect::<Vec<_>>(),
        "more": more,
        "count": totals.count,
        "inflow_cents": totals.inflow,
        "outflow_cents": totals.outflow,
        "elsewhere": totals.elsewhere,
    }))
    .into_response())
}

/// Ten years: more than any source sends, and a stop for a mistyped year.
pub const MOST_DAYS: i64 = 3653;

/// Daily net worth, as far back as there are transactions, from each account's balances on record. The days before the
/// first of them, in an account that isn't for investing, are worked back from it with the transactions (balances keep
/// the provider's sign). A closed account counts until the day it closed.
async fn net_worth_series(conn: &mut sqlx::PgConnection, accounts: &[Account], closed: &[Account], invest_ids: &[Uuid], today: NaiveDate) -> sqlx::Result<(Vec<(NaiveDate, i64)>, NaiveDate)> {
    // Only as far back as there's anything on record.
    let first: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT least((SELECT min(posted_date) FROM transactions), (SELECT min(as_of_date) FROM balance_snapshots))",
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut start = first.unwrap_or(today).max(today - Duration::days(MOST_DAYS)).min(today - Duration::days(1));
    let other: Vec<&Account> = accounts.iter().filter(|a| !a.investment() && !a.is_manual && a.balance_cents.is_some()).collect();
    let other_ids: Vec<Uuid> = other.iter().map(|a| a.id).collect();
    // One old transaction in a small account doesn't make a year of history: start when most of the money has some.
    let firsts: HashMap<Uuid, NaiveDate> = sqlx::query_as("SELECT account_id, min(posted_date) FROM transactions WHERE account_id = ANY($1) GROUP BY 1")
        .bind(&other_ids)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
    let known: Vec<(NaiveDate, i64)> =
        other.iter().filter_map(|a| Some((*firsts.get(&a.id)?, a.balance_cents.unwrap_or(0).abs()))).collect();
    if let Some(d) = mostly_known_from(known) {
        start = start.max(d.min(today - Duration::days(1)));
    }
    let series_by = report::value_series(&mut *conn, invest_ids).await?;
    // An account that already had money when it was first seen didn't grow by it that day: hold its first balance flat
    // before. One you'd just put that money in (from an account that shows it leaving) starts at nothing. Money rolled over
    // from an institution that isn't here was already yours, so that isn't new.
    let put_in = report::contributions(&mut *conn, invest_ids).await?;
    let mut padded: Vec<performance::Series> = vec![];
    for (id, s) in &series_by {
        let mut s = s.clone();
        if let Some(&(first, opening)) = s.first()
            && first > start
        {
            let near = |d: NaiveDate| (d - first).num_days().abs() <= 7;
            let funded: i64 = put_in.get(id).map_or(0, |c| c.iter().filter(|(d, _)| near(*d)).map(|(_, v)| v).sum());
            let left_elsewhere: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM transactions WHERE NOT account_id = ANY($1) AND amount_cents = -$2 AND posted_date BETWEEN $3::date - 7 AND $3::date + 7)",
            )
            .bind(invest_ids)
            .bind(opening)
            .bind(first)
            .fetch_one(&mut *conn)
            .await?;
            let rolled: i64 = if funded * 2 >= opening { rolled_over(&mut *conn, *id, first, closed).await? } else { 0 };
            s.insert(0, (start, if (funded - rolled) * 2 >= opening || left_elsewhere { 0 } else { opening }));
        }
        padded.push(s);
    }
    let lists: Vec<&performance::Series> = padded.iter().collect();
    let invest = performance::combine(&lists);
    let invest_now: i64 = accounts.iter().filter(|a| a.investment()).filter_map(|a| a.balance_cents).sum();

    let single: Vec<&Account> = accounts.iter().filter(|a| !a.investment()).chain(closed).collect();
    let single_ids: Vec<Uuid> = single.iter().map(|a| a.id).collect();
    let recorded_by = report::value_series(&mut *conn, &single_ids).await?;
    let mut moved_by: HashMap<Uuid, HashMap<NaiveDate, i64>> = HashMap::new();
    let moves: Vec<(Uuid, NaiveDate, i64)> =
        sqlx::query_as("SELECT account_id, posted_date, sum(amount_cents)::bigint FROM transactions WHERE account_id = ANY($1) AND NOT pending GROUP BY 1, 2").bind(&single_ids).fetch_all(&mut *conn).await?;
    for (id, d, cents) in moves {
        moved_by.entry(id).or_default().insert(d, cents);
    }
    let mut singles: HashMap<NaiveDate, i64> = HashMap::new();
    for a in &single {
        // In an investment account buying something only moves money around, so its transactions say nothing about the total.
        let moved = if a.investment() { HashMap::new() } else { moved_by.remove(&a.id).unwrap_or_default() };
        for (d, v) in recorded_balances(&recorded_by[&a.id], &moved, a.investment(), start, today) {
            if a.closed_on.is_none_or(|c| d < c) {
                *singles.entry(d).or_default() += v;
            }
        }
    }

    let mut out = vec![];
    let mut d = today;
    while d >= start {
        // Before the first snapshot, hold the earliest known value flat.
        let inv = performance::value_on(&invest, d).or_else(|| invest.first().map(|(_, v)| *v)).unwrap_or(invest_now);
        out.push((d, inv + singles.get(&d).copied().unwrap_or(0)));
        d -= Duration::days(1);
    }
    out.reverse();
    let held: Vec<(NaiveDate, i64)> = series_by.values().filter_map(|s| Some((s.first()?.0, s.last()?.1.abs()))).collect();
    let since = mostly_known_from(held).map_or(start, |d| d.max(start));
    Ok((out, since))
}

/// Money that came into an investment account around `first` from an account somewhere else that isn't in the app: a
/// rollover or a transfer between institutions. Not what another account here shows leaving, or one closed about then
/// held: those are on the chart already.
async fn rolled_over(conn: &mut sqlx::PgConnection, account: Uuid, first: NaiveDate, closed: &[Account]) -> sqlx::Result<i64> {
    let arrived: Vec<(NaiveDate, i64)> = sqlx::query_as(
        r"SELECT t.posted_date, t.amount_cents FROM transactions t
          WHERE t.account_id = $1 AND NOT t.pending AND t.amount_cents > 0 AND t.posted_date BETWEEN $2::date - 7 AND $2::date + 7
            AND t.description_raw ~* '(ROLL ?OVER|\mACATS?\M|\mDTCC?\M|TRANSFER OF ASSETS|(ASSET|ACCOUNT|TRUSTEE|INCOMING|RESIDUAL) TRANSFER)'
            AND t.description_raw !~* '(\mACH\M|\mEFT\M|\mWIRE\M|\mCHECKING\M|\mSAVINGS\M|PAYROLL)'
            AND NOT EXISTS (SELECT 1 FROM transactions o JOIN accounts a ON a.id = o.account_id
              WHERE o.account_id <> t.account_id AND NOT a.hidden AND NOT o.pending AND o.amount_cents = -t.amount_cents
                AND o.posted_date BETWEEN t.posted_date - 14 AND t.posted_date + 7)",
    )
    .bind(account)
    .bind(first)
    .fetch_all(&mut *conn)
    .await?;
    let mut sum = 0;
    for (date, cents) in arrived {
        let mut here = false;
        for a in closed.iter().filter(|a| a.id != account && a.closed_on.is_some_and(|c| (c - date).num_days().abs() <= 31)) {
            // Its last balance that wasn't nothing, give or take what the market did on the way.
            let held: Option<i64> = sqlx::query_scalar("SELECT balance_cents FROM balance_snapshots WHERE account_id = $1 AND balance_cents <> 0 ORDER BY as_of_date DESC LIMIT 1")
                .bind(a.id)
                .fetch_optional(&mut *conn)
                .await?;
            here |= held.is_some_and(|h| (h - cents).abs() * 10 <= cents);
        }
        if !here {
            sum += cents;
        }
    }
    Ok(sum)
}

/// One account's balance on each day, newest first, from the balances on record. Between two of them its transactions say
/// what happened (working back from the later one); with none, the earlier one stands until the next. Before the first,
/// an investment counts from when it's first seen and anything else is taken to have been worth the same.
fn recorded_balances(recorded: &[(NaiveDate, i64)], moved: &HashMap<NaiveDate, i64>, investment: bool, start: NaiveDate, today: NaiveDate) -> Vec<(NaiveDate, i64)> {
    let Some(&(first, opening)) = recorded.first() else { return vec![] };
    let by_day: HashMap<NaiveDate, i64> = recorded.iter().copied().collect();
    let mut out = vec![];
    let mut later: Option<i64> = None;
    let mut d = today;
    while d >= start {
        let v = match by_day.get(&d) {
            Some(v) => *v,
            None => match later {
                Some(l) if !moved.is_empty() => l,
                _ if d < first => if investment { 0 } else { opening },
                _ => performance::value_on(recorded, d).unwrap_or(opening),
            },
        };
        out.push((d, v));
        // The end of the day before, once something later is on record to work back from.
        later = (later.is_some() || by_day.contains_key(&d)).then(|| v - moved.get(&d).copied().unwrap_or(0));
        d -= Duration::days(1);
    }
    out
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

#[cfg(test)]
mod net_worth_tests {
    use super::*;
    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }
    #[test]
    fn recorded_balances_hold_until_the_next_one_or_follow_the_transactions() {
        let at = |list: &[(NaiveDate, i64)], day| list.iter().find(|(x, _)| *x == d(day)).unwrap().1;
        // A car: worth 20,000 until it's written down on the 10th.
        let car = recorded_balances(&[(d(5), 2_000_000), (d(10), 1_800_000)], &HashMap::new(), false, d(1), d(12));
        assert_eq!([at(&car, 1), at(&car, 5), at(&car, 9), at(&car, 10), at(&car, 12)], [2_000_000, 2_000_000, 2_000_000, 1_800_000, 1_800_000]);
        // With transactions, the days between and before are worked back from the later balance.
        let moved = HashMap::from([(d(8), -5_000), (d(3), 1_000)]);
        let cash = recorded_balances(&[(d(5), 20_000), (d(10), 15_000)], &moved, false, d(1), d(12));
        assert_eq!([at(&cash, 2), at(&cash, 3), at(&cash, 7), at(&cash, 8), at(&cash, 12)], [19_000, 20_000, 20_000, 15_000, 15_000]);
        assert_eq!(at(&recorded_balances(&[(d(5), 700)], &HashMap::new(), true, d(1), d(12)), 4), 0);
    }
}
