//! Reviewing uncategorized transactions a merchant at a time. This only reads: a category is saved
//! when you pick one (POST /transactions/bulk_category). Ones you'd rather leave without a category can be ignored.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use uuid::Uuid;

use super::api_v1::txn_json;
use super::core::*;
use crate::ledger::{edits, search};
use crate::models::{settings, Category, TxnRow, TXN_ROW_SELECT};
use crate::recurring::{self, Item};
use crate::state::AppState;
use crate::util::pluralize;

/// Whether a charge on `date` is one of this item's (a few days either side of when it's due).
fn on_schedule(i: &Item, date: NaiveDate) -> bool {
    const SLACK: i64 = 5;
    let every = match i.cadence.as_str() {
        "weekly" => return (i.next_date - date).num_days() % 7 == 0,
        "biweekly" => return [0, 1, 2, 12, 13].contains(&(i.next_date - date).num_days().rem_euclid(14)),
        "semimonthly" => return true,
        "monthly" => 1,
        "quarterly" => 3,
        "yearly" => 12,
        _ => return false,
    };
    let months = (i.next_date.year() - date.year()) * 12 + i.next_date.month() as i32 - date.month() as i32;
    (months - 1..=months + 1).filter(|m| m % every == 0).any(|m| {
        let start = crate::util::add_months(crate::util::month_start(i.next_date), -m);
        let due = start.with_day(i.next_date.day().min(crate::util::month_end(start).day())).unwrap_or(start);
        (due - date).num_days().abs() <= SLACK
    })
}

/// The recurring item these charges are, if one says: the same merchant, or the same amount on its schedule.
fn recurring_for<'a>(items: &'a [Item], payee: &str, rows: &[&TxnRow]) -> Option<&'a Item> {
    let same_way = |i: &Item| rows.iter().all(|t| (t.amount_cents > 0) == (i.amount_cents > 0));
    items.iter().find(|i| !i.payee_normalized.is_empty() && i.payee_normalized == payee && same_way(i)).or_else(|| {
        items
            .iter()
            .find(|i| i.payee_normalized.is_empty() && i.amount_cents != 0 && rows.iter().all(|t| t.amount_cents == i.amount_cents && on_schedule(i, t.posted_date)))
    })
}

/// POST /api/v1/review/ignore: ids, always ("1": the merchants' new ones too). Leaves them without a category and stops asking.
pub async fn ignore(State(st): State<AppState>, ctx: Ctx, Form(p): Form<Vec<(String, String)>>) -> Res {
    let ids = match edits::distinct(&all_values(&p, "ids")) {
        Ok(ids) => ids,
        Err(e) => return Ok(super::transactions::error_reply(&ctx, &e.to_string())),
    };
    let mut tx = st.db.begin().await?;
    let done: Vec<Uuid> =
        sqlx::query_scalar("UPDATE transactions SET review_ignored = true, updated_at = now() WHERE id = ANY($1) AND NOT review_ignored RETURNING id").bind(&ids).fetch_all(&mut *tx).await?;
    let mut payees: Vec<String> = vec![];
    if first_value(&p, "always").as_deref() == Some("1") {
        payees = sqlx::query_scalar("INSERT INTO review_ignored_payees (payee_normalized) SELECT DISTINCT payee_normalized FROM transactions WHERE id = ANY($1) AND payee_normalized <> '' ON CONFLICT DO NOTHING RETURNING payee_normalized")
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
    }
    // Only what this changed, so undoing it leaves earlier ones ignored.
    let undo = Uuid::new_v4();
    settings::set(&mut tx, &format!("{IGNORE_UNDO}{undo}"), &json!({ "ids": done, "payees": payees })).await?;
    // Undo shows for seconds; a day covers any window left open.
    sqlx::query("DELETE FROM app_settings WHERE key LIKE 'ignore_undo%' AND updated_at < now() - interval '1 day'").execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true, "message": format!("Ignored {}", pluralize(ids.len() as i64, "transaction")), "undo_id": undo })).into_response())
}

/// Settings key prefix: each ignoring has its own, so two windows don't undo each other's.
const IGNORE_UNDO: &str = "ignore_undo:";

/// POST /api/v1/review/undo: undo_id (the last one if left out). Asks about the ones you ignored again.
pub async fn undo_ignore(State(st): State<AppState>, ctx: Ctx, Form(p): Form<Vec<(String, String)>>) -> Res {
    let change = match super::transactions::undo_id(&p) {
        Ok(c) => c,
        Err(e) => return Ok(super::transactions::error_reply(&ctx, e)),
    };
    let mut tx = st.db.begin().await?;
    let last: Option<Value> = sqlx::query_scalar(
        "DELETE FROM app_settings WHERE key = (SELECT key FROM app_settings WHERE key LIKE $1 || '%' AND ($2::text IS NULL OR key = $1 || $2) ORDER BY updated_at DESC LIMIT 1) RETURNING value",
    )
    .bind(IGNORE_UNDO)
    .bind(change.map(|c| c.to_string()))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(last) = last.filter(|v| v.is_object()) else { return Ok(super::transactions::error_reply(&ctx, "Nothing to undo")) };
    let texts = |key: &str| last[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>();
    let ids: Vec<Uuid> = texts("ids").iter().filter_map(|i| i.parse().ok()).collect();
    sqlx::query("UPDATE transactions SET review_ignored = false, updated_at = now() WHERE id = ANY($1)").bind(&ids).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM review_ignored_payees WHERE payee_normalized = ANY($1)").bind(texts("payees")).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true, "message": "Back under To review" })).into_response())
}

/// POST /api/v1/review/new_ones: payee, on ("1" or "0"). Whether an ignored merchant's new transactions are ignored too;
/// the ones already ignored stay so either way.
pub async fn new_ones(State(st): State<AppState>, ctx: Ctx, Form(p): Form<Vec<(String, String)>>) -> Res {
    let Some(payee) = first_value(&p, "payee").filter(|p| !p.is_empty()) else { return Ok(super::transactions::error_reply(&ctx, "Pick a merchant")) };
    let on = first_value(&p, "on").as_deref() == Some("1");
    let mut tx = st.db.begin().await?;
    if on {
        sqlx::query("INSERT INTO review_ignored_payees (payee_normalized) VALUES ($1) ON CONFLICT DO NOTHING").bind(&payee).execute(&mut *tx).await?;
    } else if sqlx::query("DELETE FROM review_ignored_payees WHERE payee_normalized = $1").bind(&payee).execute(&mut *tx).await?.rows_affected() > 0 {
        // Those that came in meanwhile were only ignored through the merchant.
        sqlx::query("UPDATE transactions SET review_ignored = true, updated_at = now() WHERE payee_normalized = $1 AND category_id IS NULL AND NOT review_ignored")
            .bind(&payee)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "ok": true, "message": if on { "New ones will be ignored too" } else { "New ones will show in To review" } })).into_response())
}

/// POST /api/v1/review/restore: payee. Puts a merchant's ignored transactions, and its new ones, back under "To review".
pub async fn restore(State(st): State<AppState>, Form(p): Form<Vec<(String, String)>>) -> Res {
    let payee = first_value(&p, "payee").unwrap_or_default();
    let mut tx = st.db.begin().await?;
    sqlx::query("DELETE FROM review_ignored_payees WHERE payee_normalized = $1").bind(&payee).execute(&mut *tx).await?;
    sqlx::query("UPDATE transactions SET review_ignored = false, updated_at = now() WHERE payee_normalized = $1 AND review_ignored").bind(&payee).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true, "message": "Back under To review" })).into_response())
}

#[derive(serde::Deserialize)]
pub struct Which {
    ignored: Option<String>,
}

/// GET /api/v1/review: what "To review" lists, grouped by merchant, the ones with most to review first.
/// With ignored=1, the ones you ignored instead.
pub async fn groups(State(st): State<AppState>, Query(q): Query<Which>) -> Res {
    let not = if q.ignored.as_deref() == Some("1") { "" } else { "NOT" };
    let mut conn = st.db.acquire().await?;
    let rows: Vec<TxnRow> =
        sqlx::query_as(&format!("{TXN_ROW_SELECT} WHERE NOT a.hidden {} AND {not} {} ORDER BY t.posted_date DESC, t.id", search::UNCATEGORIZED, search::IGNORED)).fetch_all(&mut *conn).await?;
    let usable: HashMap<i64, String> = Category::all(&mut conn).await?.into_iter().filter(|c| !c.archived).map(|c| (c.id, c.name)).collect();
    let items: Vec<Item> = recurring::items(&mut conn)
        .await?
        .into_iter()
        .filter(|i| !i.hidden && i.interest_account_id.is_none() && i.loan_account_id.is_none() && i.category_id.is_some_and(|c| usable.contains_key(&c)))
        .collect();
    let quiet: Vec<String> = sqlx::query_scalar("SELECT payee_normalized FROM review_ignored_payees").fetch_all(&mut *conn).await?;
    let mut order: Vec<&str> = vec![];
    let mut by: HashMap<&str, Vec<&TxnRow>> = HashMap::new();
    for t in &rows {
        let list = by.entry(t.payee_normalized.as_str()).or_default();
        if list.is_empty() {
            order.push(&t.payee_normalized);
        }
        list.push(t);
    }
    // Stable: merchants with as many stay newest first.
    order.sort_by_key(|p| std::cmp::Reverse(by[p].len()));
    let groups: Vec<Value> = order
        .into_iter()
        .map(|payee| {
            let list = &by[payee];
            let suggestion = recurring_for(&items, payee, list).map(|i| json!({ "category_id": i.category_id, "from": i.name }));
            json!({
                "payee": payee,
                "name": list[0].alias.clone().unwrap_or_else(|| list[0].payee()),
                "count": list.len(),
                "total_cents": list.iter().map(|t| t.amount_cents).sum::<i64>(),
                "first_date": list[list.len() - 1].posted_date,
                "last_date": list[0].posted_date,
                "suggestion": suggestion,
                "new_ones_too": quiet.iter().any(|q| q == payee),
                // As many as one save takes; the rest come up next.
                "rows": list.iter().take(edits::MAX_IDS).map(|t| txn_json(t)).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({ "groups": groups })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yearly_charge_is_matched_around_its_day() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        let i = |cadence: &str, next: &str| Item {
            id: 1, name: "Prime".into(), payee_normalized: String::new(), amount_cents: -13_900, cadence: cadence.into(), next_date: d(next),
            category_id: Some(1), active: true, hidden: false, interest_account_id: None, loan_account_id: None,
        };
        assert!(on_schedule(&i("yearly", "2027-12-08"), d("2026-12-09")));
        assert!(!on_schedule(&i("yearly", "2027-12-08"), d("2026-11-09")));
        assert!(on_schedule(&i("monthly", "2027-01-31"), d("2026-11-30")));
        assert!(on_schedule(&i("monthly", "2027-01-01"), d("2026-11-29")), "a few days early, in the month before");
        assert!(!on_schedule(&i("monthly", "2027-01-01"), d("2026-11-15")));
    }
}
