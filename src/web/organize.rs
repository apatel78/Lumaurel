//! JSON for the React app's organizing tools: trips, renaming, recurring
//! bills and category rules. Owner-only, like the rest of /api/v1.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};
use uuid::Uuid;

use super::api_v1::txn_json;
use super::core::*;
use crate::categorize::classifier;
use crate::ledger::edits;
use crate::models::{TxnRow, TXN_ROW_SELECT};
use crate::recurring;
use crate::state::AppState;
use crate::util::pluralize;
use crate::money;

type Pairs = Form<Vec<(String, String)>>;

fn ok(message: impl Into<String>) -> Res {
    Ok(Json(json!({ "ok": true, "message": message.into() })).into_response())
}

fn invalid(message: &str) -> Res {
    Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, message))
}

fn field<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim()).unwrap_or("")
}

/// 1–100 characters, or an error message.
fn name_of(raw: &str) -> Result<String, &'static str> {
    let n: String = crate::util::typed_name(raw).split_whitespace().collect::<Vec<_>>().join(" ");
    if n.is_empty() {
        Err("Enter a name")
    } else if n.chars().count() > 100 {
        Err("Names are 100 characters at most")
    } else {
        Ok(n)
    }
}

fn date_of(raw: &str) -> Result<Option<NaiveDate>, &'static str> {
    if raw.is_empty() {
        return Ok(None);
    }
    match crate::util::parse_iso_date(raw) {
        Some(d) => Ok(Some(d)),
        _ => Err("Dates look like 2026-12-31"),
    }
}

fn ids_of(pairs: &[(String, String)]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = all_values(pairs, "ids").iter().filter_map(|s| Uuid::parse_str(s).ok()).collect();
    ids.sort();
    ids.dedup();
    ids.truncate(edits::MAX_IDS);
    ids
}

// ---- Trips -----------------------------------------------------------------

/// What each trip cost, by category: (trip, category, cents), largest first. The list and the trip's own page both use
/// this. A split counts line by line, refunds come off, and money moved between your own accounts (a card payment) or
/// into investments isn't a cost, nor does income that came in meanwhile make it cheaper. Hidden accounts are left out.
async fn trip_spending(db: &mut sqlx::PgConnection, trip: Option<i64>) -> sqlx::Result<Vec<(i64, Option<i64>, i64)>> {
    sqlx::query_as(
        "SELECT t.trip_id, c.id, (-sum(coalesce(s.amount_cents, t.amount_cents)))::bigint
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         LEFT JOIN transaction_splits s ON s.transaction_id = t.id
         LEFT JOIN categories c ON c.id = coalesce(s.category_id, t.category_id)
         WHERE t.trip_id IS NOT NULL AND ($1::bigint IS NULL OR t.trip_id = $1) AND NOT a.hidden AND coalesce(c.kind, '') NOT IN ('transfer', 'income')
           AND (s.transaction_id IS NOT NULL OR t.kind NOT IN ('transfer', 'investment', 'income', 'interest'))
         GROUP BY 1, 2 ORDER BY 1, 3 DESC, 2",
    )
    .bind(trip)
    .fetch_all(db)
    .await
}

/// GET /api/v1/trips — every trip with its totals and top categories.
pub async fn trips(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let rows: Vec<(i64, String, Option<NaiveDate>, Option<NaiveDate>, Option<String>, i64, Option<NaiveDate>, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT tr.id, tr.name, tr.start_date, tr.end_date, tr.note, count(t.id), min(t.posted_date), max(t.posted_date)
         FROM trips tr LEFT JOIN (SELECT t.* FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE NOT a.hidden) t ON t.trip_id = tr.id
         GROUP BY tr.id ORDER BY coalesce(tr.start_date, min(t.posted_date)) DESC NULLS LAST, tr.id DESC",
    )
    .fetch_all(&mut *conn)
    .await?;
    let cats = trip_spending(&mut conn, None).await?;
    let list: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let by_category: Vec<Value> =
                cats.iter().filter(|c| c.0 == r.0).map(|c| json!({ "category_id": c.1, "spent_cents": c.2 })).collect();
            json!({ "id": r.0, "name": r.1, "start_date": r.2, "end_date": r.3, "note": r.4, "count": r.5,
                    "total_cents": cats.iter().filter(|c| c.0 == r.0).map(|c| c.2).sum::<i64>(),
                    "first_date": r.6, "last_date": r.7, "by_category": by_category })
        })
        .collect();
    let suggestions = crate::trips::suggestions(&mut conn, ctx.today).await?;
    Ok(Json(json!({ "trips": list, "suggestions": suggestions })).into_response())
}

/// A bill that repeats (rent, a subscription) isn't part of a trip just because it fell during one.
const REPEATING: &str = "EXISTS (SELECT 1 FROM recurring r WHERE r.active AND r.payee_normalized <> '' AND r.payee_normalized = t.payee_normalized)";

/// GET /api/v1/trips/{id} — the trip, its transactions, and unassigned spending
/// from its dates (a day either side) you might want to add.
pub async fn trip(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let mut conn = st.db.acquire().await?;
    let t: (i64, String, Option<NaiveDate>, Option<NaiveDate>, Option<String>) =
        sqlx::query_as("SELECT id, name, start_date, end_date, note FROM trips WHERE id = $1").bind(id).fetch_optional(&mut *conn).await?.or_404()?;
    let rows: Vec<TxnRow> = sqlx::query_as(&format!("{TXN_ROW_SELECT} WHERE t.trip_id = $1 AND NOT a.hidden ORDER BY t.posted_date, t.created_at"))
        .bind(id)
        .fetch_all(&mut *conn)
        .await?;
    // Repeating bills that only show as suggestions so far (ones you dismissed stay dismissed).
    let mine = recurring::items(&mut conn).await?;
    let guessed: Vec<String> = recurring::detect(&mut conn, ctx.today)
        .await?
        .into_iter()
        .map(|d| d.payee)
        .filter(|p| !mine.iter().any(|i| &i.payee_normalized == p))
        .collect();
    let candidates: Vec<TxnRow> = match (t.2, t.3) {
        (Some(from), Some(to)) => {
            sqlx::query_as(&format!(
                "{TXN_ROW_SELECT} WHERE t.trip_id IS NULL AND NOT a.hidden AND t.amount_cents < 0 AND t.kind = 'expense'
                   AND NOT {REPEATING} AND t.payee_normalized <> ALL($3) AND t.posted_date BETWEEN $1 AND $2 ORDER BY t.posted_date, t.created_at LIMIT 200"
            ))
            .bind(from.checked_sub_signed(Duration::days(1)).unwrap_or(from))
            .bind(to.checked_add_signed(Duration::days(1)).unwrap_or(to))
            .bind(&guessed)
            .fetch_all(&mut *conn)
            .await?
        }
        _ => vec![],
    };
    // Flights and hotels are often paid for weeks before you go.
    let bookings: Vec<TxnRow> = match t.2 {
        Some(from) => {
            sqlx::query_as(&format!(
                "{TXN_ROW_SELECT} WHERE t.trip_id IS NULL AND NOT a.hidden AND t.amount_cents < 0 AND t.kind = 'expense'
                   AND t.category_id = (SELECT id FROM categories WHERE key = 'travel') AND NOT {REPEATING} AND t.payee_normalized <> ALL($3)
                   AND t.posted_date >= $1 AND t.posted_date < $2 ORDER BY t.posted_date, t.created_at LIMIT 50"
            ))
            .bind(from - Duration::days(90))
            .bind(from - Duration::days(1))
            .bind(&guessed)
            .fetch_all(&mut *conn)
            .await?
        }
        None => vec![],
    };
    let extra: (Option<i64>, Option<String>, Option<f64>) =
        sqlx::query_as("SELECT budget_cents, currency, fx_rate FROM trips WHERE id = $1").bind(id).fetch_one(&mut *conn).await?;
    let spent = trip_spending(&mut conn, Some(id)).await?;
    let total: i64 = spent.iter().map(|c| c.2).sum();
    Ok(Json(json!({
        "trip": { "id": t.0, "name": t.1, "start_date": t.2, "end_date": t.3, "note": t.4, "total_cents": total, "count": rows.len(), "budget_cents": extra.0, "currency": extra.1, "fx_rate": extra.2 },
        "by_category": spent.iter().map(|c| json!({ "category_id": c.1, "spent_cents": c.2 })).collect::<Vec<_>>(),
        "rows": rows.iter().map(txn_json).collect::<Vec<_>>(),
        "candidates": candidates.iter().map(txn_json).collect::<Vec<_>>(),
        "bookings": bookings.iter().map(txn_json).collect::<Vec<_>>(),
    }))
    .into_response())
}

struct TripFields {
    budget: Option<i64>,
    currency: Option<String>,
    fx_rate: Option<f64>,
    name: String,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    note: Option<String>,
}

fn trip_fields(p: &[(String, String)]) -> Result<TripFields, &'static str> {
    let name = name_of(field(p, "name"))?;
    let start = date_of(field(p, "start_date"))?;
    let end = date_of(field(p, "end_date"))?.or(start);
    if let (Some(a), Some(b)) = (start, end)
        && a > b
    {
        return Err("The trip ends before it starts");
    }
    let note = Some(field(p, "note").to_string()).filter(|s| !s.is_empty());
    if note.as_ref().is_some_and(|n| n.chars().count() > 500) {
        return Err("Notes are 500 characters at most");
    }
    let raw = field(p, "budget");
    let budget = match money::parse_dollars(raw) {
        _ if raw.is_empty() => None,
        Ok(c) if c > 0 => Some(c),
        _ => return Err("Enter a budget above zero, like 1500, or leave it empty"),
    };
    let currency = Some(field(p, "currency").to_uppercase()).filter(|c| !c.is_empty() && c != "USD");
    if currency.as_ref().is_some_and(|c| c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase())) {
        return Err("Currencies are three letters, like EUR");
    }
    let fx_rate = match (&currency, field(p, "fx_rate")) {
        (None, _) => None,
        (Some(_), raw) => match raw.parse::<f64>() {
            Ok(r) if r.is_finite() && r > 0.0 && r < 1e9 => Some(r),
            _ => return Err("Enter how much of that currency one dollar buys, like 0.92"),
        },
    };
    Ok(TripFields { budget, currency, fx_rate, name, start, end, note })
}

/// POST /api/v1/trips — name, start_date, end_date, note, ids (optional: add these now).
pub async fn create_trip(State(st): State<AppState>, Form(p): Pairs) -> Res {
    let f = match trip_fields(&p) {
        Ok(f) => f,
        Err(e) => return invalid(e),
    };
    let ids = ids_of(&p);
    let mut tx = st.db.begin().await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO trips (name, start_date, end_date, note, budget_cents, currency, fx_rate) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id")
        .bind(&f.name)
        .bind(f.start)
        .bind(f.end)
        .bind(&f.note)
        .bind(f.budget)
        .bind(&f.currency)
        .bind(f.fx_rate)
        .fetch_one(&mut *tx)
        .await?;
    let n = sqlx::query("UPDATE transactions SET trip_id = $1, updated_at = now() WHERE id = ANY($2)").bind(id).bind(&ids).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    let extra = if n > 0 { format!(" with {}", pluralize(n as i64, "transaction")) } else { String::new() };
    Ok(Json(json!({ "ok": true, "id": id, "message": format!("Created {}{extra}", f.name) })).into_response())
}

/// Fills in what a form left out with what's saved. Pages send only what you changed, so one opened a while ago can't
/// put back old values you've since changed somewhere else.
fn keep_saved(p: &mut Vec<(String, String)>, saved: Vec<(&str, String)>) {
    for (k, v) in saved {
        if !p.iter().any(|(have, _)| have == k) {
            p.push((k.into(), v));
        }
    }
}

/// POST /api/v1/trips/{id}
pub async fn update_trip(State(st): State<AppState>, Path(id): Path<i64>, Form(mut p): Pairs) -> Res {
    type Saved = (String, Option<NaiveDate>, Option<NaiveDate>, Option<String>, Option<i64>, Option<String>, Option<f64>);
    let t: Saved = sqlx::query_as("SELECT name, start_date, end_date, note, budget_cents, currency, fx_rate FROM trips WHERE id = $1").bind(id).fetch_optional(&st.db).await?.or_404()?;
    let day = |d: Option<NaiveDate>| d.map(|d| d.to_string()).unwrap_or_default();
    keep_saved(
        &mut p,
        vec![
            ("name", t.0),
            ("start_date", day(t.1)),
            ("end_date", day(t.2)),
            ("note", t.3.unwrap_or_default()),
            ("budget", t.4.map(money::to_decimal).unwrap_or_default()),
            ("currency", t.5.unwrap_or_default()),
            ("fx_rate", t.6.map(|r| r.to_string()).unwrap_or_default()),
        ],
    );
    let f = match trip_fields(&p) {
        Ok(f) => f,
        Err(e) => return invalid(e),
    };
    let n = sqlx::query("UPDATE trips SET name = $2, start_date = $3, end_date = $4, note = $5, budget_cents = $6, currency = $7, fx_rate = $8 WHERE id = $1")
        .bind(id)
        .bind(&f.name)
        .bind(f.start)
        .bind(f.end)
        .bind(&f.note)
        .bind(f.budget)
        .bind(&f.currency)
        .bind(f.fx_rate)
        .execute(&st.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    ok("Trip saved")
}

/// POST /api/v1/trips/{id}/delete — the transactions stay, just ungrouped.
pub async fn delete_trip(State(st): State<AppState>, Path(id): Path<i64>) -> Res {
    sqlx::query("DELETE FROM trips WHERE id = $1").bind(id).execute(&st.db).await?;
    ok("Trip deleted. Its transactions are still in your history")
}

/// POST /api/v1/trips/{id}/add — ids. Moves them from any other trip.
pub async fn add_to_trip(State(st): State<AppState>, Path(id): Path<i64>, Form(p): Pairs) -> Res {
    let ids = ids_of(&p);
    if ids.is_empty() {
        return invalid("Pick some transactions first");
    }
    let name: String = sqlx::query_scalar("SELECT name FROM trips WHERE id = $1").bind(id).fetch_optional(&st.db).await?.or_404()?;
    let n = sqlx::query("UPDATE transactions SET trip_id = $1, updated_at = now() WHERE id = ANY($2)").bind(id).bind(&ids).execute(&st.db).await?.rows_affected();
    ok(format!("Added {} to {name}", pluralize(n as i64, "transaction")))
}

/// POST /api/v1/trips/dismiss — key: a suggested trip that wasn't one.
pub async fn dismiss_trip(State(st): State<AppState>, Form(p): Pairs) -> Res {
    let Ok(key) = Uuid::parse_str(field(&p, "key")) else { return invalid("Nothing to dismiss") };
    let mut conn = st.db.acquire().await?;
    crate::trips::dismiss(&mut conn, key).await?;
    ok("Won't suggest that again")
}

/// POST /api/v1/trips/remove — ids. Takes them out of whatever trip they're in.
pub async fn remove_from_trip(State(st): State<AppState>, Form(p): Pairs) -> Res {
    let ids = ids_of(&p);
    let n = sqlx::query("UPDATE transactions SET trip_id = NULL, updated_at = now() WHERE id = ANY($1) AND trip_id IS NOT NULL")
        .bind(&ids)
        .execute(&st.db)
        .await?
        .rows_affected();
    ok(format!("Removed {} from the trip", pluralize(n as i64, "transaction")))
}

// ---- Renaming --------------------------------------------------------------

/// POST /api/v1/transactions/{id}/rename — name, scope = one | merchant.
/// An empty name goes back to the bank's name.
pub async fn rename(State(st): State<AppState>, Path(id): Path<Uuid>, Form(p): Pairs) -> Res {
    let raw = field(&p, "name");
    let name = if raw.is_empty() {
        None
    } else {
        match name_of(raw) {
            Ok(n) => Some(n),
            Err(e) => return invalid(e),
        }
    };
    let payee: String =
        sqlx::query_scalar("SELECT payee_normalized FROM transactions WHERE id = $1").bind(id).fetch_optional(&st.db).await?.or_404()?;
    let mut tx = st.db.begin().await?;
    let message = if field(&p, "scope") == "merchant" {
        if payee.is_empty() {
            return invalid("This one has no merchant to rename. Rename just this transaction instead");
        }
        // The per-transaction names from this merchant would hide the new one.
        sqlx::query("UPDATE transactions SET display_name = NULL WHERE payee_normalized = $1 AND display_name IS NOT NULL").bind(&payee).execute(&mut *tx).await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE payee_normalized = $1").bind(&payee).fetch_one(&mut *tx).await?;
        match &name {
            Some(n) => {
                sqlx::query(
                    "INSERT INTO payee_aliases (payee_normalized, display_name) VALUES ($1, $2)
                     ON CONFLICT (payee_normalized) DO UPDATE SET display_name = excluded.display_name",
                )
                .bind(&payee)
                .bind(n)
                .execute(&mut *tx)
                .await?;
                sqlx::query("UPDATE recurring SET name = $2 WHERE payee_normalized = $1").bind(&payee).bind(n).execute(&mut *tx).await?;
                format!("Renamed {} to {n}", pluralize(count, "transaction"))
            }
            None => {
                sqlx::query("DELETE FROM payee_aliases WHERE payee_normalized = $1").bind(&payee).execute(&mut *tx).await?;
                format!("{} back to the bank's name", pluralize(count, "transaction"))
            }
        }
    } else {
        sqlx::query("UPDATE transactions SET display_name = $2, updated_at = now() WHERE id = $1").bind(id).bind(&name).execute(&mut *tx).await?;
        if name.is_some() { "Renamed".to_string() } else { "Back to the bank's name".to_string() }
    };
    tx.commit().await?;
    ok(message)
}

// ---- Recurring -------------------------------------------------------------

/// GET /api/v1/recurring — what you track, plus suggestions from history.
pub async fn recurring_list(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let today = ctx.today;
    recurring::refresh_amounts(&mut conn, today, ctx.tz).await?;
    let items = recurring::items(&mut conn).await?;
    let detected = recurring::detect(&mut conn, today).await?;
    let known: std::collections::HashSet<&str> = items.iter().map(|i| i.payee_normalized.as_str()).collect();
    let last_seen = recurring::last_seen(&mut conn, &items).await?;
    // The top of the page: what's due soon, what's next, and the year (yearly items counted once).
    let horizon = today + Duration::days(30);
    let (mut due_out, mut due_in, mut year_out, mut year_in) = (0i64, 0i64, 0i64, 0i64);
    let mut next_bill: Option<(NaiveDate, &recurring::Item)> = None;
    for i in items.iter().filter(|i| i.active && !i.hidden) {
        let seen = last_seen.get(&i.id).copied();
        let due = recurring::due_between(&i.cadence, i.next_date, today, horizon, seen).len() as i64 * i.amount_cents;
        let year = recurring::yearly_cents(&i.cadence, i.amount_cents);
        if i.amount_cents < 0 {
            due_out -= due;
            year_out -= year;
            let next = recurring::next_due(&i.cadence, i.next_date, today, seen);
            if next_bill.is_none_or(|(d, _)| next < d) {
                next_bill = Some((next, i));
            }
        } else {
            due_in += due;
            year_in += year;
        }
    }
    let summary = json!({
        "due_out_cents": due_out, "due_in_cents": due_in, "year_out_cents": year_out, "year_in_cents": year_in,
        "next": next_bill.map(|(d, i)| json!({ "name": i.name, "amount_cents": -i.amount_cents, "date": d })),
    });
    // The accounts that can pay interest (savings first), for adding their interest and showing the rate it's worked out from.
    let hysa: Vec<(Uuid, String, String, Option<i64>)> = sqlx::query_as(
        "SELECT a.id, COALESCE(a.display_name, a.source_name), a.institution,
                (SELECT balance_cents FROM balance_snapshots b WHERE b.account_id = a.id ORDER BY as_of_date DESC LIMIT 1)
         FROM accounts a WHERE a.account_type NOT IN ('loan', 'credit_card') AND NOT a.hidden AND NOT a.pending_import AND a.closed_on IS NULL AND a.duplicate_of IS NULL ORDER BY (a.account_type <> 'hysa'), a.display_order, a.created_at",
    )
    .fetch_all(&mut *conn)
    .await?;
    // Active loans, for splitting one payment between them. A loan's own "due" row (the servicer sends one
    // dated with the payoff date) says what that loan's share is.
    let loans: Vec<(Uuid, String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT a.id, COALESCE(a.display_name, a.source_name),
                (SELECT balance_cents FROM balance_snapshots b WHERE b.account_id = a.id ORDER BY as_of_date DESC LIMIT 1),
                (SELECT (x.row_data->>'amount_cents')::bigint FROM archived_transactions x
                 WHERE x.account_id = a.id AND x.reason = 'loan_junk' AND (x.row_data->>'amount_cents')::bigint > 0 AND x.row_data->>'description_raw' ~ '^[0-9]{1,2}/[0-9]{1,2}/[0-9]{4}$'
                 ORDER BY x.archived_at DESC, x.id DESC LIMIT 1)
         FROM accounts a WHERE a.account_type = 'loan' AND NOT a.hidden AND NOT a.pending_import AND a.closed_on IS NULL AND a.duplicate_of IS NULL ORDER BY a.display_order, a.created_at",
    )
    .fetch_all(&mut *conn)
    .await?;
    // Every loan can take a share; the ones with nothing owed are marked so they can be left out by default.
    let loans_json: Vec<Value> = loans
        .iter()
        .map(|(id, name, balance, due)| json!({ "id": id, "name": name, "balance_cents": balance.map(i64::abs), "due_cents": due, "active": balance.unwrap_or(0) != 0 }))
        .collect();
    // Merchants that are loan servicers (by what their transactions say), whose payment could cover several loans.
    let servicer_payees: std::collections::HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT payee_normalized FROM transactions WHERE payee_normalized = ANY($2) AND upper(description_raw || ' ' || coalesce(payee_raw, '')) ~ $1",
    )
    .bind(crate::categorize::defaults::LOAN_SERVICERS.replace(r"\b", r"\y"))
    .bind(items.iter().map(|i| i.payee_normalized.clone()).collect::<Vec<_>>())
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let mut hysa_json: Vec<Value> = vec![];
    for (id, name, institution, balance) in &hysa {
        let apy = crate::apy::for_id(&mut conn, *id, name, today).await?;
        let tracked = items.iter().any(|i| i.interest_account_id == Some(*id) && !i.hidden);
        hysa_json.push(json!({ "id": id, "name": name, "institution": institution, "balance_cents": balance, "apy": apy, "tracked": tracked }));
    }
    let items: Vec<Value> = items
        .iter()
        .filter(|i| !i.hidden)
        .map(|i| {
            let seen = last_seen.get(&i.id).copied();
            let next = recurring::next_due(&i.cadence, i.next_date, today, seen);
            let monthly = monthly_cents(&i.cadence, i.amount_cents);
            let interest = i.interest_account_id.and_then(|a| hysa_json.iter().find(|h| h["id"] == json!(a)).cloned());
            json!({ "id": i.id, "name": i.name, "payee": i.payee_normalized, "amount_cents": i.amount_cents, "cadence": i.cadence,
                    "next_date": next, "category_id": i.category_id, "active": i.active, "monthly_cents": monthly,
                    "last_seen": seen, "interest": interest, "loan": i.loan_account_id.is_some(),
                    "splittable": i.interest_account_id.is_none() && i.amount_cents < 0 && loans_json.len() > 1
                        && (servicer_payees.contains(&i.payee_normalized) || i.name.to_lowercase().contains("loan")) })
        })
        .collect();
    let suggestions: Vec<&recurring::Detected> = detected.iter().filter(|d| !known.contains(d.payee.as_str())).collect();
    Ok(Json(json!({
        "items": items,
        "summary": summary,
        "suggestions": suggestions,
        "hysa": hysa_json,
        "loans": loans_json,
        "cadences": recurring::CADENCES.iter().map(|(k, l)| json!({ "key": k, "label": l })).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// Roughly what it costs per month, for the totals line.
fn monthly_cents(cadence: &str, cents: i64) -> i64 {
    match cadence {
        "weekly" => cents * 52 / 12,
        "biweekly" => cents * 26 / 12,
        "semimonthly" => cents * 2,
        "quarterly" => cents / 3,
        "yearly" => cents / 12,
        _ => cents,
    }
}

struct RecurringFields {
    name: String,
    amount_cents: i64,
    cadence: String,
    next_date: NaiveDate,
    category_id: Option<i64>,
    active: bool,
}

async fn recurring_fields(db: &sqlx::PgPool, p: &[(String, String)]) -> Res<Result<RecurringFields, &'static str>> {
    let name = match name_of(field(p, "name")) {
        Ok(n) => n,
        Err(e) => return Ok(Err(e)),
    };
    let Ok(cents) = money::parse_dollars(field(p, "amount")) else { return Ok(Err("Amounts are dollars, like 15.49")) };
    if cents == 0 {
        return Ok(Err("Enter an amount above zero"));
    }
    let amount_cents = if field(p, "direction") == "in" { cents.abs() } else { -cents.abs() };
    let cadence = field(p, "cadence").to_string();
    if !recurring::valid_cadence(&cadence) {
        return Ok(Err("Pick how often it repeats"));
    }
    let next_date = match date_of(field(p, "next_date")) {
        Ok(Some(d)) => d,
        Ok(None) => return Ok(Err("Enter the next date")),
        Err(e) => return Ok(Err(e)),
    };
    let category_id = field(p, "category_id").parse::<i64>().ok();
    if let Some(c) = category_id {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1)").bind(c).fetch_one(db).await?;
        if !exists {
            return Ok(Err("Pick a category"));
        }
    }
    Ok(Ok(RecurringFields { name, amount_cents, cadence, next_date, category_id, active: field(p, "active") != "0" }))
}

/// POST /api/v1/recurring — name, amount, direction (in|out), cadence, next_date,
/// category_id, payee (optional: ties it to a merchant so the guess stops showing).
pub async fn create_recurring(State(st): State<AppState>, Form(p): Pairs) -> Res {
    let f = match recurring_fields(&st.db, &p).await? {
        Ok(f) => f,
        Err(e) => return invalid(e),
    };
    let payee: String = field(&p, "payee").chars().take(200).collect();
    sqlx::query(
        "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, category_id, active) VALUES ($1, $2, $3, $4, $5, $6, true)
         ON CONFLICT (payee_normalized) WHERE payee_normalized <> '' DO UPDATE
           SET name = excluded.name, amount_cents = excluded.amount_cents, cadence = excluded.cadence,
               next_date = excluded.next_date, category_id = excluded.category_id, active = true, hidden = false",
    )
    .bind(&f.name)
    .bind(&payee)
    .bind(f.amount_cents)
    .bind(&f.cadence)
    .bind(f.next_date)
    .bind(f.category_id)
    .execute(&st.db)
    .await?;
    // Named something other than the bank's text: use that name everywhere.
    if !payee.is_empty() && f.name != crate::categorize::payees::display(&payee) {
        name_merchant(&st.db, &payee, &f.name).await?;
    }
    ok(format!("Tracking {}", f.name))
}

/// POST /api/v1/recurring/interest — account_id, apy (optional: only when you want to set your own rate; left out
/// it follows the account's rate, which is refreshed on every sync), next_date (optional).
pub async fn create_interest(State(st): State<AppState>, ctx: Ctx, Form(p): Pairs) -> Res {
    let Ok(account) = field(&p, "account_id").parse::<Uuid>() else { return invalid("Pick an account") };
    let mut conn = st.db.acquire().await?;
    let row: Option<(String, String, Option<i32>)> =
        sqlx::query_as("SELECT COALESCE(display_name, source_name), account_type, interest_rate_bps FROM accounts WHERE id = $1").bind(account).fetch_optional(&mut *conn).await?;
    let Some((name, kind, mut bps)) = row else { return invalid("That account no longer exists") };
    if kind == "loan" || kind == "credit_card" {
        return invalid("Interest can only be tracked for an account that earns it, not a loan or credit card");
    }
    let typed = field(&p, "apy").trim().trim_end_matches('%').trim().to_string();
    if !typed.is_empty() {
        match money::parse_dollars(&typed) {
            Ok(v) if (1..=2_500).contains(&v) => {
                bps = Some(v as i32);
                sqlx::query("UPDATE accounts SET interest_rate_bps = $2 WHERE id = $1").bind(account).bind(bps).execute(&mut *conn).await?;
            }
            _ => return invalid("Enter the APY as a percentage, like 3.8"),
        }
    }
    if crate::apy::for_account(&mut conn, account, &name, bps, ctx.today).await?.is_none() {
        return invalid("There's no APY to work from yet. Type it in, or put it in the account's name, like “3.80% APY”");
    }
    let next_date = match date_of(field(&p, "next_date")) {
        Ok(d) => d,
        Err(e) => return invalid(e),
    };
    if !recurring::track_interest(&mut conn, account, &name, next_date, ctx.today).await? {
        return invalid("That account's interest is already tracked");
    }
    recurring::refresh_amounts(&mut conn, ctx.today, ctx.tz).await?;
    ok(format!("Tracking {name} interest"))
}

/// Shows every transaction from this merchant under `name` (what "Rename every" does), so a
/// bill named here reads the same in the transaction list.
async fn name_merchant(db: &sqlx::PgPool, payee: &str, name: &str) -> sqlx::Result<()> {
    if payee.is_empty() {
        return Ok(());
    }
    let mut tx = db.begin().await?;
    // The per-transaction names from this merchant would hide the new one.
    sqlx::query("UPDATE transactions SET display_name = NULL WHERE payee_normalized = $1 AND display_name IS NOT NULL").bind(payee).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO payee_aliases (payee_normalized, display_name) VALUES ($1, $2)
         ON CONFLICT (payee_normalized) DO UPDATE SET display_name = excluded.display_name",
    )
    .bind(payee)
    .bind(name)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// POST /api/v1/recurring/{id}
pub async fn update_recurring(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(mut p): Pairs) -> Res {
    // Interest is worked out from the account, so there's no amount to type (or to get wrong).
    // Only its name, APY (on the account) and category change; it stays monthly on its own date.
    type Saved = (String, i64, String, NaiveDate, Option<i64>, bool);
    let saved: Saved = sqlx::query_as("SELECT name, amount_cents, cadence, next_date, category_id, active FROM recurring WHERE id = $1").bind(id).fetch_optional(&st.db).await?.or_404()?;
    keep_saved(
        &mut p,
        vec![
            ("name", saved.0),
            ("amount", money::to_decimal(saved.1.abs())),
            ("direction", if saved.1 > 0 { "in" } else { "out" }.into()),
            ("cadence", saved.2),
            ("next_date", saved.3.to_string()),
            ("category_id", saved.4.map(|c| c.to_string()).unwrap_or_default()),
            ("active", if saved.5 { "1" } else { "0" }.into()),
        ],
    );
    let interest: Option<(NaiveDate,)> = sqlx::query_as("SELECT next_date FROM recurring WHERE id = $1 AND interest_account_id IS NOT NULL").bind(id).fetch_optional(&st.db).await?;
    if let Some((next,)) = interest {
        p.retain(|(k, _)| !["amount", "direction", "cadence", "next_date"].contains(&k.as_str()));
        p.push(("amount".into(), "0.01".into()));
        p.push(("direction".into(), "in".into()));
        p.push(("cadence".into(), "monthly".into()));
        p.push(("next_date".into(), next.to_string()));
    }
    let mut f = match recurring_fields(&st.db, &p).await? {
        Ok(f) => f,
        Err(e) => return invalid(e),
    };
    // The list shows the next date rolled forward from the saved one. Getting that same date
    // back means it wasn't changed, so keep the original (a bill on the 31st stays there).
    let old: Option<(String, NaiveDate, Option<NaiveDate>, String, String)> = sqlx::query_as(
        "SELECT cadence, next_date, (SELECT max(posted_date) FROM transactions t WHERE t.payee_normalized = r.payee_normalized AND (t.amount_cents > 0) = (r.amount_cents > 0)), name, payee_normalized
         FROM recurring r WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&st.db)
    .await?;
    let renamed = old.as_ref().filter(|o| o.3 != f.name).map(|o| o.4.clone());
    if let Some((cadence, saved, seen, _, _)) = old
        && cadence == f.cadence
        && f.next_date == recurring::next_due(&cadence, saved, ctx.today, seen)
    {
        f.next_date = saved;
    }
    let n = sqlx::query(
        "UPDATE recurring SET name = $2, amount_set_at = CASE WHEN interest_account_id IS NULL AND amount_cents <> $3 THEN now() ELSE amount_set_at END,
           amount_cents = CASE WHEN interest_account_id IS NULL THEN $3 ELSE amount_cents END, cadence = $4, next_date = $5, category_id = $6, active = $7 WHERE id = $1",
    )
        .bind(id)
        .bind(&f.name)
        .bind(f.amount_cents)
        .bind(&f.cadence)
        .bind(f.next_date)
        .bind(f.category_id)
        .bind(f.active)
        .execute(&st.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    if let Some(payee) = renamed {
        name_merchant(&st.db, &payee, &f.name).await?;
    }
    ok(if f.active { "Saved" } else { "Paused. It won't show in Upcoming" })
}

/// POST /api/v1/recurring/{id}/split — account_id and amount, repeated once per loan. One payment that really
/// covers several loans becomes one payment per loan; the parts must add up to the payment. The original is kept
/// out of sight so it isn't detected again.
pub async fn split_recurring(State(st): State<AppState>, Path(id): Path<i64>, Form(p): Pairs) -> Res {
    let mut parts: Vec<(Uuid, i64)> = vec![];
    let accounts: Vec<&str> = p.iter().filter(|(k, _)| k == "account_id").map(|(_, v)| v.as_str()).collect();
    let amounts: Vec<&str> = p.iter().filter(|(k, _)| k == "amount").map(|(_, v)| v.as_str()).collect();
    if accounts.len() != amounts.len() {
        return invalid("Each loan needs an amount");
    }
    for (a, m) in accounts.iter().zip(&amounts) {
        let Ok(acct) = a.parse::<Uuid>() else { return invalid("Pick the loans") };
        let Ok(cents) = money::parse_dollars(m) else { return invalid("Amounts are dollars, like 42.99") };
        if cents <= 0 {
            return invalid("Each part needs an amount above zero");
        }
        if parts.iter().any(|x| x.0 == acct) {
            return invalid("A loan can only be listed once");
        }
        parts.push((acct, cents));
    }
    if parts.len() < 2 {
        return invalid("Split it between at least two loans");
    }
    let mut tx = st.db.begin().await?;
    let row: Option<(i64, String, NaiveDate, Option<i64>, Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as("SELECT amount_cents, cadence, next_date, category_id, interest_account_id, loan_account_id FROM recurring WHERE id = $1 AND NOT hidden").bind(id).fetch_optional(&mut *tx).await?;
    let Some((total, cadence, next_date, category, interest, loan)) = row else { return Err(AppError::NotFound) };
    if total >= 0 || interest.is_some() {
        return invalid("Only a bill can be split between loans");
    }
    if parts.iter().map(|x| x.1).sum::<i64>() != -total {
        return invalid(&format!("The parts have to add up to {}", money::format(-total)));
    }
    for (acct, cents) in &parts {
        let name: Option<(String, String)> = sqlx::query_as("SELECT COALESCE(display_name, source_name), account_type FROM accounts WHERE id = $1").bind(acct).fetch_optional(&mut *tx).await?;
        let Some((name, kind)) = name else { return invalid("That loan no longer exists") };
        if kind != "loan" {
            return invalid("Only loans can share a payment");
        }
        sqlx::query(
            "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, category_id, active, loan_account_id) VALUES ($1, '', $2, $3, $4, $5, true, $6)
             ON CONFLICT (loan_account_id) WHERE loan_account_id IS NOT NULL DO UPDATE
               SET amount_cents = excluded.amount_cents, cadence = excluded.cadence, next_date = excluded.next_date, category_id = excluded.category_id, active = true, hidden = false",
        )
        .bind(format!("{name} payment"))
        .bind(-cents)
        .bind(&cadence)
        .bind(next_date)
        .bind(category)
        .bind(acct)
        .execute(&mut *tx)
        .await?;
    }
    // A loan's own payment that keeps a share of it now holds that share; any other gives way to its parts.
    if !loan.is_some_and(|l| parts.iter().any(|p| p.0 == l)) {
        sqlx::query("UPDATE recurring SET hidden = true, active = false WHERE id = $1").bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    ok(format!("Split between {} loans", parts.len()))
}

/// POST /api/v1/recurring/{id}/delete
pub async fn delete_recurring(State(st): State<AppState>, Path(id): Path<i64>) -> Res {
    // Kept out of sight rather than removed, so the same bill isn't suggested all over again.
    // (A savings account's interest and a loan's payment are kept too, so they aren't started again by themselves.)
    sqlx::query("UPDATE recurring SET hidden = true, active = false WHERE id = $1 AND (payee_normalized <> '' OR interest_account_id IS NOT NULL OR loan_account_id IS NOT NULL)").bind(id).execute(&st.db).await?;
    sqlx::query("DELETE FROM recurring WHERE id = $1 AND payee_normalized = '' AND interest_account_id IS NULL AND loan_account_id IS NULL").bind(id).execute(&st.db).await?;
    ok("Deleted")
}

/// POST /api/v1/recurring/dismiss — payee, name. Hides a suggestion for good
/// (kept as a hidden row; tracking the bill yourself brings it back).
pub async fn dismiss_recurring(State(st): State<AppState>, ctx: Ctx, Form(p): Pairs) -> Res {
    let payee = field(&p, "payee");
    if payee.is_empty() {
        return invalid("Nothing to dismiss");
    }
    let name = name_of(field(&p, "name")).unwrap_or_else(|_| crate::categorize::payees::display(payee));
    let amount = field(&p, "amount_cents").parse::<i64>().unwrap_or(0);
    sqlx::query(
        "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, active, hidden) VALUES ($1, $2, $3, 'monthly', $4, false, true)
         ON CONFLICT (payee_normalized) WHERE payee_normalized <> '' DO UPDATE SET active = false, hidden = true",
    )
    .bind(&name)
    .bind(payee)
    .bind(amount)
    .bind(ctx.today)
    .execute(&st.db)
    .await?;
    ok(format!("Won't suggest {name} again"))
}

/// POST /api/v1/recurring/dismiss/undo — payee. Suggests it again.
pub async fn undo_dismiss_recurring(State(st): State<AppState>, Form(p): Pairs) -> Res {
    let payee = field(&p, "payee");
    if payee.is_empty() {
        return invalid("Nothing to undo");
    }
    sqlx::query("DELETE FROM recurring WHERE payee_normalized = $1 AND hidden AND NOT active").bind(payee).execute(&st.db).await?;
    ok("Suggested again")
}

// ---- Rules -------------------------------------------------------------------

/// GET /api/v1/rules — rule writes go through /settings/rules (JSON when asked).
pub async fn rules(State(st): State<AppState>) -> Res {
    let rows: Vec<(i64, String, String, String, i32, Option<i64>, Option<i64>, bool, i32, i64, Option<Uuid>, Option<String>, Vec<i64>)> = sqlx::query_as(
        "SELECT r.id, r.field, r.match, r.pattern, r.priority, r.amount_min_cents, r.amount_max_cents, r.enabled, r.match_count,
                r.set_category_id, r.account_id, coalesce(a.display_name, a.source_name), r.also_category_ids
         FROM category_rules r LEFT JOIN accounts a ON a.id = r.account_id ORDER BY r.priority, NOT (r.field = 'payee' AND r.match = 'equals'), r.id",
    )
    .fetch_all(&st.db)
    .await?;
    let rules: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({ "id": r.0, "field": r.1, "match": r.2, "pattern": r.3, "priority": r.4, "amount_min_cents": r.5, "amount_max_cents": r.6,
                    "enabled": r.7, "match_count": r.8, "category_id": r.9, "also_category_ids": r.12, "account_id": r.10, "account_name": r.11 })
        })
        .collect();
    Ok(Json(json!({
        "rules": rules,
        "fields": super::settings::RULE_FIELDS.iter().map(|(k, l)| json!({ "key": k, "label": l })).collect::<Vec<_>>(),
        "matches": super::settings::RULE_MATCHES.iter().map(|(k, l)| json!({ "key": k, "label": l })).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// POST /api/v1/rules/{id}/toggle — on/off without re-entering the rule.
pub async fn toggle_rule(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let mut tx = st.db.begin().await?;
    let was = edits::rule_row(&mut tx, id).await?.or_404()?;
    edits::remember(&mut tx).await?;
    let before = classifier::rule(&mut tx, id).await?;
    let on: bool = sqlx::query_scalar("UPDATE category_rules SET enabled = NOT enabled WHERE id = $1 RETURNING enabled")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .or_404()?;
    let changed = classifier::classify_after_rule(&mut tx, before).await?.changed_ids;
    let said = edits::where_to(&mut tx, &changed).await?;
    let undo = edits::keep_rule_change(&mut tx, was, false).await?;
    tx.commit().await?;
    super::transactions::undoable_reply(&ctx, &format!("Rule {}. {said}", if on { "on" } else { "off" }), undo)
}
