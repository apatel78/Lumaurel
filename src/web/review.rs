//! Reviewing uncategorized transactions a merchant at a time. This only reads: a category is saved
//! when you pick one (POST /transactions/bulk_category).

use std::collections::HashMap;

use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};

use super::api_v1::txn_json;
use super::core::*;
use crate::ledger::{edits, search};
use crate::models::{Category, TxnRow, TXN_ROW_SELECT};
use crate::recurring::{self, Item};
use crate::state::AppState;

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

/// GET /api/v1/review: what "To review" lists, grouped by merchant, the ones with most to review first.
pub async fn groups(State(st): State<AppState>) -> Res {
    let mut conn = st.db.acquire().await?;
    let rows: Vec<TxnRow> =
        sqlx::query_as(&format!("{TXN_ROW_SELECT} WHERE NOT a.hidden {} ORDER BY t.posted_date DESC, t.id", search::TO_REVIEW)).fetch_all(&mut *conn).await?;
    let usable: HashMap<i64, String> = Category::all(&mut conn).await?.into_iter().filter(|c| !c.archived).map(|c| (c.id, c.name)).collect();
    let items: Vec<Item> = recurring::items(&mut conn)
        .await?
        .into_iter()
        .filter(|i| !i.hidden && i.interest_account_id.is_none() && i.loan_account_id.is_none() && i.category_id.is_some_and(|c| usable.contains_key(&c)))
        .collect();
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
