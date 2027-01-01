//! JSON for the React app's Spending, Income, Investments, HSA, Loans,
//! Accounts and Categories pages. Writes go through the existing form
//! endpoints, which answer in JSON when asked.

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::Json;
use chrono::{Datelike, Duration, NaiveDate};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::api_v1::txn_json;
use super::core::*;
use crate::contributions;
use crate::recurring;
use crate::categorize::payees;
use crate::income::{detect, sources};
use crate::investments::performance::{self, Perf, Series};
use crate::investments::report::{self, Holding};
use crate::ledger::search::{Params, Search};
use crate::models::{self, settings, display_balance, last_sync_success, Account, Category, ACCOUNT_TYPES, GROUP_ORDER};
use crate::state::AppState;
use crate::util::{add_months, month_end, month_key, month_start, parse_month};
use crate::{spending, ui};

#[derive(Deserialize, Default)]
pub struct MonthQuery {
    month: Option<String>,
    /// Spending only: categories to leave out, "3,12,none". Each stands for itself, not the ones under it.
    hide: Option<String>,
}

fn month_of(q: &MonthQuery, today: NaiveDate) -> NaiveDate {
    let current = month_start(today);
    q.month.as_deref().and_then(parse_month).map(month_start).filter(|m| *m <= current).unwrap_or(current)
}

fn series(s: &[(NaiveDate, i64)]) -> Vec<Value> {
    s.iter().map(|(d, c)| json!([d, c])).collect()
}

fn month_json(month: NaiveDate, today: NaiveDate) -> Value {
    let current = month_start(today);
    json!({ "start": month, "key": month_key(month), "label": ui::month_label(month), "current": month == current,
            "day": if month == current { today.day() } else { month_end(month).day() }, "days_in_month": month_end(month).day() })
}

// ---- Spending ------------------------------------------------------------------

/// GET /api/v1/spending?month=YYYY-MM&hide=3,12
pub async fn spending(State(st): State<AppState>, ctx: Ctx, Query(q): Query<MonthQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let month = month_of(&q, ctx.today);
    let hide: Vec<i64> = q.hide.as_deref().unwrap_or_default().split(',').filter_map(|c| if c == "none" { Some(0) } else { c.parse().ok() }).take(500).collect();
    // The budget and limits are for everything, whatever is left out of the page.
    let all = spending::by_category(&mut conn, month).await?;
    let rows = if hide.is_empty() { all.clone() } else { spending::by_category_between(&mut conn, month, month_end(month), &hide).await? };
    let in_all = |id: Option<i64>| all.iter().find(|r| r.category_id == id).map_or(0, |r| r.spent_cents);
    let mut limits = spending::limits_for(&mut conn, month).await?;
    let trend = spending::monthly_totals(&mut conn, month, 12, spending::Filter::Except(&hide)).await?;
    let cats = Category::all(&mut conn).await?;
    // Limits only mean something on spending categories.
    let expense: HashSet<i64> = cats.iter().filter(|c| c.kind == "expense").map(|c| c.id).collect();
    limits.retain(|id, _| expense.contains(id) && (!hide.contains(id) || rows.iter().any(|r| r.category_id == Some(*id))));
    let mut out: Vec<Value> = rows
        .iter()
        .map(|r| json!({ "category_id": r.category_id, "spent_cents": r.spent_cents, "count": r.count, "own_cents": r.own_cents, "own_count": r.own_count, "limit_cents": r.category_id.and_then(|i| limits.get(&i)), "limit_spent_cents": in_all(r.category_id) }))
        .collect();
    // Limits with nothing spent yet still show.
    for (id, l) in &limits {
        if !rows.iter().any(|r| r.category_id == Some(*id)) {
            out.push(json!({ "category_id": id, "spent_cents": 0, "count": 0, "own_cents": 0, "own_count": 0, "limit_cents": l, "limit_spent_cents": in_all(Some(*id)) }));
        }
    }
    // So a limited category under others isn't left on its own.
    let listed: HashSet<i64> = rows.iter().filter_map(|r| r.category_id).chain(limits.keys().copied()).collect();
    let above: HashSet<i64> = cats.iter().filter(|c| listed.contains(&c.id)).flat_map(|c| c.parent_ids.iter().copied()).filter(|p| !listed.contains(p)).collect();
    out.extend(above.iter().map(|id| json!({ "category_id": id, "spent_cents": 0, "count": 0, "own_cents": 0, "own_count": 0, "limit_cents": null })));
    let total: i64 = rows.iter().map(|r| r.own_cents).sum();
    // For the month under way, last month up to the same day is the fair comparison.
    let same_days = if month == month_start(ctx.today) {
        let from = crate::util::add_months(month, -1);
        let to = from.with_day(ctx.today.day().min(month_end(from).day())).unwrap_or(from);
        Some(spending::total_between(&mut conn, from, to, &hide).await?)
    } else {
        None
    };
    let budget = spending::monthly_budget(&mut conn, month).await?;
    // Bills you've confirmed that are still to come this month are already spoken for.
    let due: i64 = if month == month_start(ctx.today) {
        let end = month_end(month);
        recurring::upcoming(&mut conn, ctx.today, ctx.tz)
            .await?
            .iter()
            .filter(|u| u.confirmed && u.amount_cents < 0 && u.date <= end && u.category_id.is_none_or(|c| expense.contains(&c)))
            .map(|u| -u.amount_cents)
            .sum()
    } else {
        0
    };
    let previous = if trend.len() >= 2 { trend[trend.len() - 2].1 } else { 0 };
    Ok(Json(json!({
        "month": month_json(month, ctx.today),
        "total_cents": total,
        "previous_cents": previous,
        "previous_same_days_cents": same_days,
        "budget_cents": budget,
        "budget_spent_cents": all.iter().map(|r| r.own_cents).sum::<i64>(),
        "bills_due_cents": due,
        "trend": series(&trend),
        "history_from": spending::history_from(&mut conn).await?,
        "rows": out,
    }))
    .into_response())
}

/// GET /api/v1/spending/{category_id}?month=YYYY-MM
pub async fn spending_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Query(q): Query<MonthQuery>) -> Res {
    category_page(&st, &ctx, id, &q, false).await
}

/// One category's month, year of totals, merchants (or payers) and transactions.
async fn category_page(st: &AppState, ctx: &Ctx, id: i64, q: &MonthQuery, income: bool) -> Res {
    let mut conn = st.db.acquire().await?;
    let month = month_of(q, ctx.today);
    let c = Category::find(&mut conn, id).await?.or_404()?;
    // It and the ones under it.
    let family = Category::with_children(&mut conn, &[c.id]).await?;
    // `counted`: only what counts toward this category, at the part that does (a split's line).
    let (trend, limit, merchants, counted, history_from) = if income {
        let payers = sources::category_payers(&mut conn, &family, month).await?;
        (
            sources::category_totals(&mut conn, &family, month, 12).await?,
            None,
            payers.into_iter().map(|(payee, name, cents, count)| json!({ "name": name.unwrap_or_else(|| payees::display(&payee)), "payee": payee, "spent_cents": cents, "count": count })).collect::<Vec<_>>(),
            sources::category_lines(&mut conn, &family, month).await?,
            sources::history_from(&mut conn).await?,
        )
    } else {
        let merchants = spending::merchants(&mut conn, &family, month).await?;
        (
            spending::monthly_totals(&mut conn, month, 12, spending::Filter::Categories(&family)).await?,
            spending::limits_for(&mut conn, month).await?.get(&c.id).copied(),
            merchants.iter().map(|m| json!({ "payee": m.payee, "name": m.name, "spent_cents": m.spent_cents, "count": m.count })).collect(),
            spending::category_lines(&mut conn, &family, month).await?,
            spending::history_from(&mut conn).await?,
        )
    };
    let params = Params { category: Some(c.id.to_string()), from: Some(month.to_string()), to: Some(month_end(month).to_string()), ..Default::default() };
    // The whole month: the list has to add up to the figure above it.
    let rows = Search::with_children(&mut conn, &params).await?.all(&mut conn).await?;
    let rows: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            // One you also filed here is listed, but adds nothing.
            let cents = counted.get(&r.id).copied().or(r.also_category_ids.iter().any(|x| family.contains(x)).then_some(0))?;
            let mut v = serde_json::to_value(txn_json(r)).unwrap_or_default();
            v["in_category_cents"] = json!(cents);
            Some(v)
        })
        .collect();
    // What each category under it took, and what's filed under it directly.
    let parts: Vec<(Option<i64>, i64, i64)> = if family.len() < 2 {
        vec![]
    } else if income {
        sources::by_category(&mut conn, month).await?.into_iter().map(|r| (r.category_id, r.own_cents, r.own_count)).collect()
    } else {
        spending::by_category(&mut conn, month).await?.into_iter().map(|r| (r.category_id, r.own_cents, r.own_count)).collect()
    };
    let (own_cents, own_count) = parts.iter().find(|p| p.0 == Some(c.id)).map_or((0, 0), |p| (p.1, p.2));
    let children: Vec<Value> = family
        .iter()
        .filter(|id| **id != c.id)
        .map(|id| {
            let (cents, count) = parts.iter().find(|p| p.0 == Some(*id)).map_or((0, 0), |p| (p.1, p.2));
            json!({ "category_id": id, "spent_cents": cents, "count": count })
        })
        .collect();
    Ok(Json(json!({
        "category": { "id": c.id, "key": c.key, "name": c.name, "kind": c.kind, "color": c.color, "icon": c.icon, "parent_ids": c.parent_ids },
        "own_cents": own_cents,
        "own_count": own_count,
        "children": children,
        "month": month_json(month, ctx.today),
        "spent_cents": trend.last().map(|t| t.1).unwrap_or(0),
        "limit_cents": limit,
        "trend": series(&trend),
        "history_from": history_from,
        "merchants": merchants,
        "rows": rows,
    }))
    .into_response())
}

fn income_json(r: sources::CategoryIncome) -> Value {
    json!({ "category_id": r.category_id, "total_cents": r.total_cents, "count": r.count, "own_cents": r.own_cents, "own_count": r.own_count })
}

// ---- Income --------------------------------------------------------------------

/// GET /api/v1/income?month=YYYY-MM
pub async fn income(State(st): State<AppState>, ctx: Ctx, Query(q): Query<MonthQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let month = month_of(&q, ctx.today);
    let months = sources::monthly(&mut conn, month, 12).await?;
    let since = sources::history_from(&mut conn).await?;
    let (average, average_months) = sources::average_monthly(&months, month_start(ctx.today), since);
    // The average before the latest full month, to show where it's heading.
    let latest_full = months.iter().rev().map(|m| m.month).find(|m| *m < month_start(ctx.today));
    let (average_before, _) = latest_full.map_or((0, 0), |m| sources::average_monthly(&months, m, since));
    let rows: Vec<(i64, String, String, String, Option<i64>, i64, i32, NaiveDate, String)> = sqlx::query_as(
        "SELECT id, name, cadence, status, category_id, typical_amount_cents, deposit_count, last_seen, payee_normalized FROM income_sources WHERE status <> 'removed' ORDER BY status = 'suggested' DESC, last_seen DESC",
    )
    .fetch_all(&mut *conn)
    .await?;
    let by_category = sources::by_category(&mut conn, month).await?;
    // The month before, up to the same day while this one is still going.
    let before = add_months(month, -1);
    let until = if month == month_start(ctx.today) { month_end(before).min(before + chrono::Duration::days(ctx.today.day0() as i64)) } else { month_end(before) };
    let previous = sources::total_between(&mut conn, before, until).await?;
    let payers = sources::unlisted(&mut conn, ctx.today).await?;
    Ok(Json(json!({
        "month": month_json(month, ctx.today),
        "by_category": by_category.into_iter().map(income_json).collect::<Vec<_>>(),
        "previous_cents": previous,
        "previous_until": until,
        "history_from": since,
        "payers": payers.into_iter().map(|(p, n, last)| json!({ "payee": p, "name": payees::display(&p), "count": n, "last_seen": last })).collect::<Vec<_>>(),
        "average_cents": average,
        "average_before_cents": average_before,
        "average_months": average_months,
        "months": months.iter().map(|m| json!({ "month": m.month, "total_cents": m.total, "paychecks": m.paychecks, "interest": m.interest, "dividends": m.dividends, "other": m.other })).collect::<Vec<_>>(),
        "buckets": sources::BUCKETS.iter().map(|b| json!({ "key": b, "label": sources::bucket_label(b) })).collect::<Vec<_>>(),
        "sources": rows.into_iter().map(|r| json!({
            "id": r.0, "name": payees::recase(r.1, &r.8), "cadence": r.2, "cadence_label": detect::cadence_label(&r.2), "status": r.3, "category_id": r.4,
            "typical_cents": r.5, "deposit_count": r.6, "last_seen": r.7,
        })).collect::<Vec<_>>(),
    }))
    .into_response())
}

#[derive(Deserialize, Default)]
pub struct YearQuery {
    year: Option<i32>,
}

/// GET /api/v1/spending/year?year=2026: a calendar year's spending, in the same shape as income/year.
pub async fn spending_year(State(st): State<AppState>, ctx: Ctx, Query(q): Query<YearQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let years = spending::years(&mut conn).await?;
    let year = q.year.filter(|y| years.contains(y)).or(years.first().copied()).unwrap_or(ctx.today.year());
    let (Some(jan), Some(dec)) = (NaiveDate::from_ymd_opt(year, 1, 1), NaiveDate::from_ymd_opt(year, 12, 1)) else { return Err(AppError::NotFound) };
    let months = spending::monthly_totals(&mut conn, dec, 12, spending::Filter::All).await?;
    let by_category = spending::by_category_between(&mut conn, jan, month_end(dec), &[]).await?;
    let lines = spending::by_merchant(&mut conn, jan, month_end(dec)).await?;
    let since = spending::history_from(&mut conn).await?;
    Ok(Json(json!({
        "year": year,
        "years": years,
        "through": if year == ctx.today.year() { Some(ctx.today) } else { None },
        "history_from": since,
        "total_cents": months.iter().map(|m| m.1).sum::<i64>(),
        "months": series(&months),
        "by_category": by_category.iter().map(|r| json!({ "category_id": r.category_id, "total_cents": r.spent_cents, "count": r.count, "own_cents": r.own_cents, "own_count": r.own_count })).collect::<Vec<_>>(),
        "lines": lines.into_iter().map(|(cat, m)| json!({ "payee": m.payee, "name": m.name, "category_id": cat, "total_cents": m.spent_cents, "count": m.count })).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// GET /api/v1/income/year?year=2026: a calendar year's income by month, category and payer, for taxes.
pub async fn income_year(State(st): State<AppState>, ctx: Ctx, Query(q): Query<YearQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let years = sources::years(&mut conn).await?;
    let year = q.year.filter(|y| years.contains(y)).or(years.first().copied()).unwrap_or(ctx.today.year());
    let (Some(jan), Some(dec)) = (NaiveDate::from_ymd_opt(year, 1, 1), NaiveDate::from_ymd_opt(year, 12, 1)) else { return Err(AppError::NotFound) };
    let months = sources::monthly(&mut conn, dec, 12).await?;
    let by_category = sources::by_category_between(&mut conn, jan, month_end(dec)).await?;
    let lines = sources::by_payer(&mut conn, jan, month_end(dec)).await?;
    // Pay from before the first bank transaction isn't here, which matters on a tax return.
    let since = sources::history_from(&mut conn).await?;
    Ok(Json(json!({
        "year": year,
        "years": years,
        // The year under way isn't a full one yet.
        "through": if year == ctx.today.year() { Some(ctx.today) } else { None },
        "history_from": since,
        "total_cents": months.iter().map(|m| m.total).sum::<i64>(),
        "months": months.iter().map(|m| json!([m.month, m.total])).collect::<Vec<_>>(),
        "by_category": by_category.into_iter().map(income_json).collect::<Vec<_>>(),
        "lines": lines.into_iter().map(|l| json!({ "payee": l.payee, "name": l.name.unwrap_or_else(|| payees::display(&l.payee)), "category_id": l.category_id,
            "total_cents": l.cents, "count": l.count })).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// GET /api/v1/income/{category_id}?month=YYYY-MM: one income category, shaped like a spending one.
pub async fn income_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Query(q): Query<MonthQuery>) -> Res {
    category_page(&st, &ctx, id, &q, true).await
}

// ---- Investments, HSA, Loans ---------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct InvestQuery {
    p: Option<String>,
    from: Option<String>,
    to: Option<String>,
    /// One account, or several with commas between. None is all of them.
    account: Option<String>,
}

fn perf_json(p: &Perf) -> Value {
    json!({ "start": p.start, "finish": p.finish, "start_value_cents": p.start_value, "end_value_cents": p.end_value, "change_cents": p.change,
            "contributions_cents": p.contributions, "gain_cents": p.gain, "return_rate": p.return_rate })
}

fn holding_json(h: &Holding) -> Value {
    json!({ "id": h.security_id, "symbol": h.symbol, "name": h.name, "type": h.security_type, "quantity": h.quantity, "price_cents": h.price_cents,
            "value_cents": h.value_cents, "cost_basis_cents": h.cost_basis_cents, "cost_from": h.cost_from, "gain_cents": h.gain_cents(), "period_change_cents": h.period_change_cents(),
            "accounts": h.accounts, "as_of": h.as_of_date })
}

/// GET /api/v1/investments?p=1Y&account=… — kind "hsa" (path /api/v1/hsa) shows the HSA.
async fn invest_page(st: &AppState, ctx: &Ctx, q: &InvestQuery, hsa: bool) -> Res {
    let mut conn = st.db.acquire().await?;
    let today = ctx.today;
    let period = report::period(&mut conn, q.p.as_deref(), q.from.as_deref(), q.to.as_deref()).await?;
    let types: &[&str] = if hsa { &["hsa"] } else { &models::INVESTMENT_TYPES };
    let accounts = report::accounts(&mut conn, types).await?;
    let period_json = json!({ "key": period.key, "from": period.from, "to": period.to });
    if accounts.is_empty() {
        return Ok(Json(json!({ "empty": true, "period": period_json, "accounts": [], "holdings": [], "chart": [] })).into_response());
    }
    let asked: Vec<Uuid> = q.account.as_deref().unwrap_or_default().split(',').filter_map(|a| Uuid::parse_str(a).ok()).collect();
    let selected = some_of(&accounts, &asked);
    let ids: Vec<Uuid> = selected.clone().unwrap_or_else(|| accounts.iter().map(|a| a.id).collect());
    let group = report::performance(&mut conn, &ids, &period, today).await?;
    let all_group = if selected.is_some() { report::performance(&mut conn, &accounts.iter().map(|a| a.id).collect::<Vec<_>>(), &period, today).await? } else { group_clone(&group) };
    let holdings = report::holdings(&mut conn, &ids, group.perf.start).await?;
    let cash = report::cash(&mut conn, &accounts.iter().map(|a| a.id).collect::<Vec<_>>()).await?;
    let held: HashSet<&String> = holdings.iter().flat_map(|h| h.accounts.iter()).collect();
    let mut body = json!({
        "empty": false,
        "period": period_json,
        "selected": selected,
        "rebalance": settings::get(&mut conn, &rebalance_key(selected.as_deref())).await?,
        "perf": perf_json(&group.perf),
        "chart": series(&group.chart),
        "accounts": accounts.iter().map(|a| {
            let p = all_group.per_account.get(&a.id);
            json!({ "id": a.id, "name": a.name(), "institution": a.institution, "type_label": a.type_label(),
                    "value_cents": p.map(|p| p.end_value), "gain_cents": p.filter(|p| p.start < p.finish).map(|p| p.gain), "return_rate": p.and_then(|p| p.return_rate),
                    "cash_cents": cash.get(&a.id) })
        }).collect::<Vec<_>>(),
        "holdings": holdings.iter().map(holding_json).collect::<Vec<_>>(),
        "without_holdings": accounts.iter().filter(|a| ids.contains(&a.id) && !held.contains(&a.name())).map(|a| a.name()).collect::<Vec<_>>(),
    });
    if hsa {
        let series_by = report::value_series(&mut conn, &ids).await?;
        let total: i64 = series_by.values().map(|s| performance::value_on(s, today).unwrap_or(0)).sum();
        let invested: i64 = holdings.iter().filter(|h| h.security_type != "cash").map(|h| h.value_cents).sum();
        let jan1 = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
        // The same total as the contributions card's.
        let prefs = contributions::Prefs::load(&mut conn).await?;
        let limits = contributions::limits(&mut conn, st.http.as_ref(), chrono::Utc::now()).await?;
        let put_in = contributions::year(&mut conn, contributions::Family::Hsa, today.year(), today, &limits, &prefs).await?;
        // Real withdrawals this year, whatever period the chart shows. One that arrived in another of your HSAs only moved.
        let moved = report::moves(&mut conn, &ids).await?;
        let mut arrived: Vec<(Uuid, NaiveDate, i64)> = moved.iter().flat_map(|(id, l)| l.iter().filter(|m| m.cents > 0 && !m.refund).map(|m| (*id, m.date, m.cents))).collect();
        let mut withdrawn = 0;
        for (id, m) in moved.iter().flat_map(|(id, l)| l.iter().map(move |m| (id, m))).filter(|(_, m)| m.date >= jan1 && m.date <= today && (m.cents < 0 || m.refund)) {
            match arrived.iter().position(|a| a.0 != *id && a.2 == -m.cents && (a.1 - m.date).num_days().abs() <= 5) {
                Some(i) => drop(arrived.remove(i)),
                None => withdrawn -= m.cents,
            }
        }
        body["hsa"] = json!({ "total_cents": total, "invested_cents": invested, "cash_cents": total - invested, "year": today.year(),
                              "contributed_cents": put_in.total_cents, "at_least": put_in.at_least, "withdrawals_ytd_cents": withdrawn });
    }
    Ok(Json(body).into_response())
}

/// The asked-for accounts that exist, in display order; None when that's all of them, or none.
fn some_of(accounts: &[models::Account], asked: &[Uuid]) -> Option<Vec<Uuid>> {
    let ids: Vec<Uuid> = accounts.iter().map(|a| a.id).filter(|id| asked.contains(id)).collect();
    (!ids.is_empty() && ids.len() < accounts.len()).then_some(ids)
}

/// Where the targets for these accounts are kept, whatever order they're listed in.
fn rebalance_key(selected: Option<&[Uuid]>) -> String {
    let mut ids: Vec<String> = selected.unwrap_or_default().iter().map(Uuid::to_string).collect();
    ids.sort();
    format!("rebalance:{}", if ids.is_empty() { "all".into() } else { ids.join(",") })
}

#[derive(Deserialize, serde::Serialize)]
pub struct Target {
    key: String,
    percent: Option<f64>,
    symbol: Option<String>,
    price_cents: Option<i64>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Pay {
    Deposit,
    Cash,
    Sell,
}

#[derive(Deserialize, serde::Serialize)]
pub struct Plan {
    targets: Vec<Target>,
    pay: Pay,
    from: Option<Vec<String>>,
    whole: bool,
}

#[derive(Deserialize)]
pub struct RebalanceBody {
    accounts: Vec<Uuid>,
    plan: Plan,
}

/// POST /api/v1/rebalance: keeps the targets for some accounts together (none listed: all of them). No targets clears them.
pub async fn save_rebalance(State(st): State<AppState>, ctx: Ctx, Json(b): Json<RebalanceBody>) -> Res {
    let plan = b.plan;
    let short = |s: &str| !s.trim().is_empty() && s.chars().count() <= 80;
    let mut seen = HashSet::new();
    let fine = plan.targets.len() <= 200
        && plan.targets.iter().all(|t| {
            short(&t.key) && seen.insert(&t.key) && t.percent.is_none_or(|p| (0.0..=100.0).contains(&p)) && t.symbol.as_deref().is_none_or(short) && t.price_cents.is_none_or(|c| c > 0)
        })
        && plan.from.as_ref().is_none_or(|f| f.len() <= 500 && f.iter().all(|k| short(k)));
    if !fine {
        return Ok(ctx.redirect_alert("/investments", "Each target needs a percentage from 0 to 100"));
    }
    if plan.targets.iter().filter_map(|t| t.percent).sum::<f64>() > 100.0001 {
        return Ok(ctx.redirect_alert("/investments", "Targets can't add up to more than 100%"));
    }
    let mut conn = st.db.acquire().await?;
    let accounts = report::accounts(&mut conn, &models::INVESTMENT_TYPES).await?;
    let selected = some_of(&accounts, &b.accounts);
    if selected.is_none() && !b.accounts.is_empty() && !accounts.iter().all(|a| b.accounts.contains(&a.id)) {
        return Ok(ctx.redirect_alert("/investments", "Those accounts no longer exist. Reload and try again"));
    }
    let key = rebalance_key(selected.as_deref());
    if plan.targets.is_empty() {
        sqlx::query("DELETE FROM app_settings WHERE key = $1").bind(&key).execute(&mut *conn).await?;
        return Ok(ctx.redirect_notice("/investments", "Targets cleared"));
    }
    settings::set(&mut conn, &key, &json!(plan)).await?;
    Ok(ctx.redirect_notice("/investments", "Targets saved"))
}

fn group_clone(g: &report::Group) -> report::Group {
    report::Group { perf: g.perf.clone(), per_account: g.per_account.clone(), chart: g.chart.clone() }
}

pub async fn investments(State(st): State<AppState>, ctx: Ctx, Query(q): Query<InvestQuery>) -> Res {
    invest_page(&st, &ctx, &q, false).await
}

pub async fn hsa(State(st): State<AppState>, ctx: Ctx, Query(q): Query<InvestQuery>) -> Res {
    invest_page(&st, &ctx, &q, true).await
}

/// GET /api/v1/loans — what's owed and what you've paid each month.
pub async fn loans(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let month = month_start(ctx.today);
    let (closed, loans): (Vec<Account>, Vec<Account>) =
        Account::all(&mut conn).await?.into_iter().filter(|a| a.account_type == "loan" && !a.hidden).partition(|a| a.closed_on.is_some());
    if loans.is_empty() {
        return Ok(Json(json!({ "loans": [], "owed_cents": 0, "paid_12_cents": 0, "paid_total_cents": 0, "owed_series": [], "payments": [], "source": "none" })).into_response());
    }
    // One you paid off and closed still counts for what you owed and paid until then.
    let ids: Vec<Uuid> = loans.iter().chain(&closed).map(|a| a.id).collect();
    let mut by_account = report::value_series(&mut conn, &ids).await?;
    for a in &closed {
        if let (Some(s), Some(day)) = (by_account.get_mut(&a.id), a.closed_on)
            && !s.is_empty()
        {
            s.retain(|(d, _)| *d < day);
            s.push((day, 0));
        }
    }
    let lists: Vec<&Series> = by_account.values().collect();
    let owed_series: Series = performance::combine(&lists).into_iter().map(|(d, c)| (d, -c)).collect();
    let mut by: HashMap<String, i64> = sqlx::query_as::<_, (String, i64)>(
        "SELECT to_char(posted_date, 'YYYY-MM'), sum(amount_cents)::bigint FROM transactions
         WHERE account_id = ANY($1) AND amount_cents > 0 AND NOT pending GROUP BY 1",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let mut source = if by.is_empty() { "none" } else { "loan" };
    if by.is_empty() {
        by = sqlx::query_as::<_, (String, i64)>(
            "SELECT to_char(t.posted_date, 'YYYY-MM'), (-sum(coalesce(s.amount_cents, t.amount_cents)))::bigint
             FROM transactions t LEFT JOIN transaction_splits s ON s.transaction_id = t.id
             JOIN accounts a ON a.id = t.account_id
             WHERE t.amount_cents < 0 AND upper(t.description_raw || ' ' || coalesce(t.payee_raw, '')) ~ $1
               AND NOT t.pending AND NOT a.hidden GROUP BY 1",
        )
        .bind(crate::categorize::defaults::LOAN_SERVICERS.replace(r"\b", r"\y"))
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
        if !by.is_empty() {
            source = "category";
        }
    }
    let start = add_months(month, -11);
    let payments: Vec<(NaiveDate, i64)> = (0..12).map(|i| add_months(start, i)).map(|m| (m, by.get(&month_key(m)).copied().unwrap_or(0))).collect();
    let mut list = vec![];
    for a in &loans {
        let mut v = loan_json(&mut conn, a.id, ctx.today).await?;
        for (key, value) in [("id", json!(a.id)), ("name", json!(a.name())), ("institution", json!(a.institution)), ("balance_cents", json!(a.display_cents())), ("updated_on", json!(updated_on(a, ctx.tz)))] {
            v[key] = value;
        }
        list.push(v);
    }
    Ok(Json(json!({
        "loans": list,
        "owed_cents": loans.iter().map(|l| l.display_cents().unwrap_or(0)).sum::<i64>(),
        "paid_12_cents": payments.iter().map(|p| p.1).sum::<i64>(),
        "paid_total_cents": by.values().sum::<i64>(),
        "owed_series": series(&owed_series),
        "payments": series(&payments),
        "source": source,
    }))
    .into_response())
}

// ---- Accounts ------------------------------------------------------------------

/// The day of the last pull, or of the newest balance for one nothing pulls.
fn updated_on(a: &Account, tz: chrono_tz::Tz) -> Option<NaiveDate> {
    a.last_pull_at.map(|t| t.with_timezone(&tz).date_naive()).or(a.balance_date)
}

fn account_json(a: &Account, now: chrono::DateTime<chrono::Utc>, tz: chrono_tz::Tz) -> Value {
    json!({
        "id": a.id, "name": a.name(), "source_name": a.source_name, "institution": a.institution, "account_type": a.account_type,
        "type_label": a.type_label(), "group": a.group(), "group_label": models::group_label(a.group()), "balance_cents": a.display_cents(),
        "balance_date": a.balance_date, "updated_on": updated_on(a, tz), "is_manual": a.is_manual, "hidden": a.hidden, "include_in_spending": a.include_in_spending,
        "stale": a.stale(now),
        "source": a.provider.as_deref().map(models::provider_label).or(a.other_provider.as_deref().map(models::provider_label)).unwrap_or(if a.is_manual { "Manual" } else { "Disconnected" }),
        "duplicate_of": a.duplicate_of, "closed_on": a.closed_on,
    })
}

fn types_json() -> Vec<Value> {
    ACCOUNT_TYPES
        .iter()
        .map(|t| { let g = models::group_of(t); json!({ "key": t, "label": models::type_label(t), "group": g, "group_label": models::group_label(g) }) })
        .collect()
}

/// GET /api/v1/accounts — grouped.
pub async fn accounts(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let now = chrono::Utc::now();
    let all = Account::all(&mut conn).await?;
    let mut rates: HashMap<Uuid, Value> = HashMap::new();
    let mut typed: HashMap<Uuid, i32> = HashMap::new();
    for (id, bps) in sqlx::query_as::<_, (Uuid, i32)>("SELECT id, interest_rate_bps FROM accounts WHERE interest_rate_bps IS NOT NULL AND account_type IN ('hysa', 'loan')")
        .fetch_all(&mut *conn)
        .await?
    {
        typed.insert(id, bps);
    }
    for a in all.iter().filter(|a| a.account_type == "hysa" && !a.hidden) {
        if let Some(r) = crate::apy::for_id(&mut conn, a.id, &a.name(), ctx.today).await? {
            rates.insert(a.id, json!(r));
        }
    }
    for a in all.iter().filter(|a| a.account_type == "loan") {
        if let Some(bps) = typed.get(&a.id) {
            rates.insert(a.id, json!({ "percent": f64::from(*bps) / 100.0, "source": "yours", "note": "Set by you" }));
        }
    }
    // What you typed, apart from what was worked out, so Edit can show it in the box.
    let typed_json: HashMap<Uuid, f64> = typed.iter().map(|(k, v)| (*k, f64::from(*v) / 100.0)).collect();
    let with_rate = |a: &Account| {
        let mut v = account_json(a, now, ctx.tz);
        v["typed_rate"] = json!(typed_json.get(&a.id));
        v
    };
    let with_apy = |a: &Account| {
        let mut v = with_rate(a);
        v["apy"] = rates.get(&a.id).cloned().unwrap_or(Value::Null);
        v
    };
    let groups: Vec<Value> = GROUP_ORDER
        .iter()
        .filter_map(|g| {
            let list: Vec<&Account> = all.iter().filter(|a| !a.hidden && a.closed_on.is_none() && a.group() == *g).collect();
            (!list.is_empty()).then(|| {
                json!({ "key": g, "label": models::group_label(g), "total_cents": list.iter().filter_map(|a| a.display_cents()).sum::<i64>(),
                        "accounts": list.iter().map(|a| with_apy(a)).collect::<Vec<_>>() })
            })
        })
        .collect();
    // What each side of a pair really has from its own source (not what was pooled in).
    let pair_ids: Vec<Uuid> = all.iter().filter(|a| a.duplicate_of.is_some()).flat_map(|a| [a.id, a.duplicate_of.unwrap_or(a.id)]).collect();
    let stat_rows: Vec<(Uuid, i64, Option<NaiveDate>, Option<NaiveDate>, i64)> = sqlx::query_as(
        "SELECT a.id,
                (SELECT count(*) FROM transactions t WHERE t.account_id = a.id AND t.merged_from IS NULL),
                (SELECT min(posted_date) FROM transactions t WHERE t.account_id = a.id AND t.merged_from IS NULL),
                (SELECT max(posted_date) FROM transactions t WHERE t.account_id = a.id AND t.merged_from IS NULL),
                (SELECT count(*) FROM holding_snapshots h WHERE h.account_id = a.id
                   AND h.as_of_date = (SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = a.id))
         FROM accounts a WHERE a.id = ANY($1)",
    )
    .bind(&pair_ids)
    .fetch_all(&mut *conn)
    .await?;
    let stats: HashMap<Uuid, Value> = stat_rows
        .into_iter()
        .map(|(id, txns, first, last, holdings)| (id, json!({ "txns": txns, "first": first, "last": last, "holdings": holdings })))
        .collect();
    let sync = super::settings::banks::sync_state(&mut conn, ctx.tz).await?;
    Ok(Json(json!({
        "groups": groups,
        "hidden": all.iter().filter(|a| a.hidden && a.duplicate_of.is_none()).map(&with_rate).collect::<Vec<_>>(),
        "closed": all.iter().filter(|a| !a.hidden && a.closed_on.is_some()).map(&with_rate).collect::<Vec<_>>(),
        // Second copies of an account (the same account through two sources), each with the copy that counts.
        "duplicates": all.iter().filter_map(|a| {
            let kept = all.iter().find(|k| Some(k.id) == a.duplicate_of)?;
            let mut v = account_json(a, now, ctx.tz);
            v["stats"] = stats.get(&a.id).cloned().unwrap_or(Value::Null);
            let mut k = account_json(kept, now, ctx.tz);
            k["stats"] = stats.get(&kept.id).cloned().unwrap_or(Value::Null);
            v["kept"] = k;
            Some(v)
        }).collect::<Vec<_>>(),
        // Pairs that look like one account, for you to decide.
        "same_maybe": crate::sync::dedupe::suggestions(&mut conn).await?.iter().filter_map(|(kept, dup, why)| {
            let find = |id: &Uuid| all.iter().find(|a| a.id == *id).map(|a| account_json(a, now, ctx.tz));
            Some(json!({ "kept": find(kept)?, "duplicate": find(dup)?, "why": why }))
        }).collect::<Vec<_>>(),
        "types": types_json(),
        "last_sync_label": sync["last_sync_label"],
        "attention": sync["attention"],
        "retrying": sync["retrying"],
        "today": ctx.today,
    }))
    .into_response())
}

/// GET /api/v1/accounts/{id}
pub async fn account(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Query(q): Query<MonthQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let a = Account::find(&mut conn, id).await?.or_404()?;
    let rows: Vec<(NaiveDate, i64)> = sqlx::query_as(
        "SELECT as_of_date, balance_cents FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    // Syncs only know today's balance, so the days before the first sync are worked out from the transactions
    // (all the way back): each day's balance is the first known one with the later transactions taken back off.
    // The ones on record, to change or delete (yours only: a bank's come back with the next sync).
    let recorded: Vec<(NaiveDate, i64)> = if a.is_manual { rows.iter().rev().map(|(d, c)| (*d, display_balance(&a.account_type, *c))).collect() } else { vec![] };
    let mut raw = rows;
    let mut estimated_until: Option<NaiveDate> = None;
    // Not for investment accounts: buying something there only moves money between cash and the holding, so the
    // transactions say nothing about the total.
    if let Some(&(first_day, first_balance)) = raw.first().filter(|_| !a.investment()) {
        let floor = ctx.today - Duration::days(super::api_v1::MOST_DAYS);
        let daily: Vec<(NaiveDate, i64)> = sqlx::query_as(
            "SELECT posted_date, sum(amount_cents)::bigint FROM transactions
             WHERE account_id = $1 AND NOT pending AND posted_date <= $2 AND posted_date >= $3 GROUP BY 1 ORDER BY 1 DESC",
        )
        .bind(id)
        .bind(first_day)
        .bind(floor)
        .fetch_all(&mut *conn)
        .await?;
        let earlier = rebuild_balances(first_day, first_balance, &daily);
        if !earlier.is_empty() {
            estimated_until = Some(first_day);
            raw.splice(0..0, earlier);
        }
    }
    let history: Vec<(NaiveDate, i64)> = raw.into_iter().map(|(d, c)| (d, display_balance(&a.account_type, c))).collect();
    let txn_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(id).fetch_one(&mut *conn).await?;
    // The month shown: the cards and the list below follow it, the chart doesn't.
    let month = month_of(&q, ctx.today);
    let month_last = month_end(month).min(ctx.today);
    let params = Params { account: Some(id.to_string()), from: Some(month.to_string()), to: Some(month_last.to_string()), ..Default::default() };
    let search = Search::new(&params);
    let (recent, more) = search.rows(&mut conn).await?;
    let month_count = search.totals(&mut conn).await?.count;
    // Change over the month: the balance at its end against the balance the month began with (the last one before it,
    // or the first one in it when the account is newer).
    let end = history.iter().rev().find(|(d, _)| *d <= month_last);
    let start = history.iter().rev().find(|(d, _)| *d < month).or_else(|| history.iter().find(|(d, _)| *d >= month && *d <= month_last));
    // Needs two different days, and the month has to have a balance of its own.
    let change = match (start, end) {
        (Some((sd, s)), Some((ed, e))) if sd != ed && *ed >= month => Some(e - s),
        _ => None,
    };
    // The balance card: what it was at the end of the month shown (today's, for the month under way).
    let balance_then = history.iter().rev().find(|(d, _)| *d <= month_last).map(|(d, c)| json!({ "date": d, "cents": c }));
    let loan = if a.account_type == "loan" { Some(loan_json(&mut conn, id, ctx.today).await?) } else { None };
    let apy = if a.account_type == "hysa" { crate::apy::for_id(&mut conn, id, &a.name(), ctx.today).await? } else { None };
    let holdings = if a.investment() { report::holdings(&mut conn, &[id], ctx.today - Duration::days(30)).await? } else { vec![] };
    // When this account's own service last brought it, not when any sync last ran.
    let last_sync: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT max(c.last_success_at) FROM accounts x JOIN connections c ON c.id = x.connection_id WHERE x.id = $1 OR x.duplicate_of = $1").bind(id).fetch_one(&mut *conn).await?;
    let sources: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT c.provider FROM accounts x JOIN connections c ON c.id = x.connection_id WHERE x.id = $1 OR x.duplicate_of = $1 ORDER BY 1 DESC",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let mut page_account = account_json(&a, chrono::Utc::now(), ctx.tz);
    page_account["sources"] = json!(sources.iter().map(|p| models::provider_label(p)).collect::<Vec<_>>());
    Ok(Json(json!({
        "last_sync_label": ui::time_label(last_sync, ctx.tz),
        "loan": loan,
        "apy": apy,
        "holdings": holdings.iter().map(holding_json).collect::<Vec<_>>(),
        "account": page_account,
        "history": series(&history),
        "balances": series(&recorded),
        "txn_count": txn_count,
        "recent": recent.iter().map(txn_json).collect::<Vec<_>>(),
        "more": more,
        "month": month_json(month, ctx.today),
        "month_count": month_count,
        "month_change_cents": change,
        "month_balance": balance_then,
        "estimated_until": estimated_until,
        "types": types_json(),
        "today": ctx.today,
    }))
    .into_response())
}

/// A loan's typed terms, and what's been paid a month lately.
async fn loan_json(conn: &mut sqlx::PgConnection, id: Uuid, today: NaiveDate) -> sqlx::Result<Value> {
    // Typed ones win; otherwise what the bank sent (through either copy of the account).
    let (rate, payment, bank_rate, bank_payment): (Option<i32>, Option<i64>, Option<i32>, Option<i64>) = sqlx::query_as(
        "SELECT a.interest_rate_bps, a.monthly_payment_cents, round((l.terms->>'interest_rate_percent')::numeric * 100)::int, (l.terms->>'minimum_payment_cents')::bigint
         FROM accounts a LEFT JOIN LATERAL (SELECT x.extra->'liability' AS terms FROM accounts x
           WHERE (x.id = a.id OR x.duplicate_of = a.id) AND x.extra->'liability' IS NOT NULL ORDER BY x.id = a.id DESC LIMIT 1) l ON true
         WHERE a.id = $1",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    let paid: Option<i64> = sqlx::query_scalar(
        "SELECT (sum(amount_cents) / greatest(count(DISTINCT date_trunc('month', posted_date)), 1))::bigint FROM transactions
         WHERE account_id = $1 AND amount_cents > 0 AND NOT pending AND posted_date > $2",
    )
    .bind(id)
    .bind(today - Duration::days(92))
    .fetch_one(conn)
    .await?;
    Ok(json!({ "rate_bps": rate.or(bank_rate), "payment_cents": payment.or(bank_payment), "average_payment_cents": paid }))
}

// ---- Categories ----------------------------------------------------------------

/// GET /api/v1/categories — every category, archived too, with how much uses it.
pub async fn categories(State(st): State<AppState>) -> Res {
    let mut conn = st.db.acquire().await?;
    let cats = Category::all(&mut conn).await?;
    let counts: HashMap<i64, i64> =
        sqlx::query_as::<_, (i64, i64)>("SELECT category_id, count(*) FROM transactions WHERE category_id IS NOT NULL GROUP BY 1").fetch_all(&mut *conn).await?.into_iter().collect();
    let rules: HashMap<i64, i64> =
        sqlx::query_as::<_, (i64, i64)>("SELECT set_category_id, count(*) FROM category_rules GROUP BY 1").fetch_all(&mut *conn).await?.into_iter().collect();
    Ok(Json(json!({
        "categories": cats.iter().map(|c| json!({ "id": c.id, "key": c.key, "name": c.name, "kind": c.kind, "color": c.color, "icon": c.icon, "archived": c.archived, "parent_ids": c.parent_ids,
            "txn_count": counts.get(&c.id).copied().unwrap_or(0), "rule_count": rules.get(&c.id).copied().unwrap_or(0) })).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// GET /api/v1/settings — the bits the Settings hub shows.
pub async fn settings(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let last_sync = last_sync_success(&mut conn).await?;
    Ok(Json(json!({
        "last_sync_label": ui::time_label(last_sync, ctx.tz),
        "dev_auth_bypass": st.cfg.dev_auth_bypass,
    }))
    .into_response())
}

/// Balances for the days before `first_day` (whose balance is `first_balance`), one per day back to the oldest
/// transaction, worked out by taking the transactions off. `daily` is each day's net amount, newest first.
/// Returned oldest first, as stored (not display) balances.
fn rebuild_balances(first_day: NaiveDate, first_balance: i64, daily: &[(NaiveDate, i64)]) -> Vec<(NaiveDate, i64)> {
    let Some(&(oldest, _)) = daily.last() else { return vec![] };
    // End-of-day balance for each day from the day before the first one down to the day before the oldest transaction.
    let mut out = vec![];
    let mut taken_off = 0;
    let mut i = 0;
    let mut day = first_day;
    // A day's balance has everything after that day taken off; the first day's own transactions are already in it.
    while day >= oldest - Duration::days(1) {
        while i < daily.len() && daily[i].0 > day {
            taken_off += daily[i].1;
            i += 1;
        }
        if day < first_day {
            out.push((day, first_balance - taken_off));
        }
        day -= Duration::days(1);
    }
    out.reverse();
    out
}

#[cfg(test)]
mod rebuild_tests {
    use super::*;
    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }
    #[test]
    fn earlier_days_come_from_taking_transactions_off() {
        // Balance $1,000 on the 10th. On the 10th itself +$50 came in; on the 7th -$200; on the 3rd +$300.
        let daily = [(d(10), 5_000), (d(7), -20_000), (d(3), 30_000)];
        let r = rebuild_balances(d(10), 100_000, &daily);
        let at = |day: u32| r.iter().find(|(x, _)| *x == d(day)).map(|(_, c)| *c);
        assert_eq!(at(9), Some(95_000)); // before the 10th's +$50
        assert_eq!(at(7), Some(95_000)); // the 7th's -$200 is in its end-of-day balance
        assert_eq!(at(6), Some(115_000)); // before it
        assert_eq!(at(3), Some(115_000));
        assert_eq!(at(2), Some(85_000)); // before the +$300: the opening balance
        assert_eq!(at(1), None);
        assert_eq!(r.first().map(|(x, _)| *x), Some(d(2)));
        assert_eq!(r.len(), 8); // the 2nd to the 9th, one a day
        assert!(rebuild_balances(d(10), 100_000, &[]).is_empty());
    }
}
