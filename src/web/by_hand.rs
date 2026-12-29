//! Transactions you type in yourself (cash, or a bank that sends nothing): add, change, delete.
//! They live beside the ones banks send, with an id of their own ("by-hand:…") that no sync or import touches.

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::core::*;
use crate::categorize::{classifier, engine, payees};
use crate::ledger::edits::{self, EditError, Reach};
use crate::models::Account;
use crate::money;
use crate::state::AppState;
use crate::util::{date_problem, parse_iso_date, typed_name};

type Pairs = Form<Vec<(String, String)>>;

const BY_HAND: &str = "source_txn_id LIKE 'by-hand:%'";
/// A balance worked out from a transaction you added, rather than one you (or a bank) recorded.
const WORKED_OUT: &str = "added";

struct Entry {
    name: String,
    cents: i64,
    date: NaiveDate,
    note: Option<String>,
}

fn entry(p: &[(String, String)], today: NaiveDate) -> Result<Entry, &'static str> {
    let get = |k: &str| first_value(p, k).unwrap_or_default().trim().to_string();
    let name = typed_name(&get("name")).split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("Say who it was, like Farmers Market");
    }
    if name.chars().count() > 100 {
        return Err("Names are 100 characters at most");
    }
    let cents = money::parse_dollars(&get("amount")).map_err(|_| "Enter the amount as dollars, like 12.50")?.abs();
    if cents == 0 {
        return Err("Enter an amount above zero");
    }
    let date = parse_iso_date(&get("date")).ok_or_else(|| date_problem(&get("date")))?;
    if date > today {
        return Err("A transaction can't be dated in the future");
    }
    let note = Some(get("note").chars().take(500).collect::<String>()).filter(|n| !n.is_empty());
    Ok(Entry { name, cents: if get("direction") == "in" { cents } else { -cents }, date, note })
}

/// Moves the balance of an account you keep by hand along with a transaction. Not for one dated before the last balance
/// on record, which already includes it. Returns whether it moved.
async fn move_balance(db: &mut PgConnection, account: Uuid, date: NaiveDate, cents: i64) -> sqlx::Result<bool> {
    let known: Option<NaiveDate> = sqlx::query_scalar("SELECT max(as_of_date) FROM balance_snapshots WHERE account_id = $1 AND source <> $2")
        .bind(account)
        .bind(WORKED_OUT)
        .fetch_one(&mut *db)
        .await?;
    if known.is_none_or(|k| date < k) {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source, recorded_at)
         SELECT $1, $2, balance_cents, $3, now() FROM balance_snapshots WHERE account_id = $1 AND as_of_date <= $2 ORDER BY as_of_date DESC LIMIT 1
         ON CONFLICT (account_id, as_of_date) DO NOTHING",
    )
    .bind(account)
    .bind(date)
    .bind(WORKED_OUT)
    .execute(&mut *db)
    .await?;
    shift(db, account, date, cents).await?;
    Ok(true)
}

async fn shift(db: &mut PgConnection, account: Uuid, from: NaiveDate, cents: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE balance_snapshots SET balance_cents = balance_cents + $3 WHERE account_id = $1 AND as_of_date >= $2").bind(account).bind(from).bind(cents).execute(db).await?;
    Ok(())
}

/// Works the worked-out balances out again after a recorded one or a transaction changed: each is the last recorded balance
/// plus what you've added since. One that no transaction needs any more goes.
pub async fn rework_balances(db: &mut PgConnection, account: Uuid) -> sqlx::Result<()> {
    let moved = format!("{BY_HAND} AND coalesce((t.raw->>'balance_moved')::boolean, false)");
    sqlx::query(&format!(
        "DELETE FROM balance_snapshots b WHERE b.account_id = $1 AND b.source = $2
           AND NOT EXISTS (SELECT 1 FROM transactions t WHERE t.account_id = $1 AND t.posted_date = b.as_of_date AND {moved})"
    ))
    .bind(account)
    .bind(WORKED_OUT)
    .execute(&mut *db)
    .await?;
    sqlx::query(&format!(
        "UPDATE balance_snapshots b SET balance_cents = r.balance_cents
             + (SELECT coalesce(sum(t.amount_cents), 0) FROM transactions t WHERE t.account_id = $1 AND t.posted_date > r.as_of_date AND t.posted_date <= b.as_of_date AND {moved})
         FROM balance_snapshots r
         WHERE b.account_id = $1 AND b.source = $2 AND r.account_id = $1 AND r.source <> $2
           AND r.as_of_date = (SELECT max(x.as_of_date) FROM balance_snapshots x WHERE x.account_id = $1 AND x.source <> $2 AND x.as_of_date < b.as_of_date)"
    ))
    .bind(account)
    .bind(WORKED_OUT)
    .execute(db)
    .await?;
    Ok(())
}

/// Takes a transaction back out of the balance, unless you've recorded a balance since: that one is right as it is.
async fn unmove_balance(db: &mut PgConnection, account: Uuid, date: NaiveDate, cents: i64, since: DateTime<Utc>) -> sqlx::Result<()> {
    let recorded: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM balance_snapshots WHERE account_id = $1 AND as_of_date >= $2 AND source <> $3 AND recorded_at > $4)")
            .bind(account)
            .bind(date)
            .bind(WORKED_OUT)
            .bind(since)
            .fetch_one(&mut *db)
            .await?;
    if !recorded {
        shift(db, account, date, -cents).await?;
    }
    Ok(())
}

fn failed(ctx: &Ctx, message: &str) -> Res {
    Ok(ctx.redirect_alert("/transactions", message))
}

/// POST /api/v1/transactions: account_id ("cash": your Cash account, made if there isn't one), name, amount, direction
/// (in|out), date, category_id and note (optional), balance ("1": move the account's balance too).
pub async fn create(State(st): State<AppState>, ctx: Ctx, Form(p): Pairs) -> Res {
    let e = match entry(&p, ctx.today) {
        Ok(e) => e,
        Err(m) => return failed(&ctx, m),
    };
    let mut tx = st.db.begin().await?;
    let wanted = first_value(&p, "account_id").unwrap_or_default();
    let mut made = false;
    let account = if wanted == "cash" {
        // Two at the same moment would each make one.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('lumaurel:cash'))").execute(&mut *tx).await?;
        let have = Account::visible(&mut tx).await?.into_iter().find(|a| a.is_manual && a.name().eq_ignore_ascii_case("cash"));
        match have {
            Some(a) => a.id,
            None => {
                made = true;
                super::accounts::insert_manual(&mut tx, "Cash", "On hand", "checking").await?
            }
        }
    } else {
        let Ok(id) = Uuid::parse_str(wanted.trim()) else { return failed(&ctx, "Pick an account") };
        id
    };
    let Some(a) = Account::find(&mut tx, account).await?.filter(|a| a.duplicate_of.is_none()) else { return failed(&ctx, "That account no longer exists") };
    let moves = a.is_manual && !a.investment() && first_value(&p, "balance").as_deref() == Some("1");
    let moved = moves && move_balance(&mut tx, account, e.date, e.cents).await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (account_id, source_txn_id, source, posted_date, amount_cents, description_raw, payee_normalized, display_name, note, kind, raw)
         VALUES ($1, 'by-hand:' || gen_random_uuid(), 'manual', $2, $3, $4, $5, $4, $6, $7, $8) RETURNING id",
    )
    .bind(account)
    .bind(e.date)
    .bind(e.cents)
    .bind(&e.name)
    .bind(payees::for_txn(None, &e.name))
    .bind(&e.note)
    .bind(engine::derive_kind(None, e.cents, &a.account_type, &e.name))
    .bind(json!({ "balance_moved": moved }))
    .fetch_one(&mut *tx)
    .await?;
    let category = first_value(&p, "category_id").and_then(|c| c.parse::<i64>().ok());
    let filed = match category {
        Some(c) => edits::set_category(&mut tx, &[id], c, Reach::Once).await.map(|_| ()),
        None => classifier::classify_edited(&mut tx, &[id], e.date, e.date).await.map(|_| ()).map_err(Into::into),
    };
    match filed {
        Ok(()) => {}
        Err(EditError::Invalid(m)) => return failed(&ctx, &m),
        Err(EditError::Db(e)) => return Err(e.into()),
    }
    tx.commit().await?;
    let message = format!("Added {}{}", e.name, if moved {
        ". The balance moved with it"
    } else if moves {
        ". The balance stays, since the last one on record is newer"
    } else if made {
        " and made a Cash account for it"
    } else {
        ""
    });
    Ok(Json(json!({ "ok": true, "id": id, "message": message })).into_response())
}

struct Saved {
    account: Uuid,
    date: NaiveDate,
    cents: i64,
    moved: bool,
    created: DateTime<Utc>,
    splits: bool,
}

async fn find(db: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Saved>> {
    let row: Option<(Uuid, NaiveDate, i64, bool, DateTime<Utc>, bool)> = sqlx::query_as(&format!(
        "SELECT account_id, posted_date, amount_cents, coalesce((raw->>'balance_moved')::boolean, false), created_at,
                EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
         FROM transactions t WHERE id = $1 AND {BY_HAND} FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| Saved { account: r.0, date: r.1, cents: r.2, moved: r.3, created: r.4, splits: r.5 }))
}

const NOT_YOURS: &str = "Only transactions you added by hand can be changed this way";

/// POST /api/v1/transactions/{id}: name, amount, direction, date of one you added. Its category and note stay.
pub async fn update(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(p): Pairs) -> Res {
    let e = match entry(&p, ctx.today) {
        Ok(e) => e,
        Err(m) => return failed(&ctx, m),
    };
    let mut tx = st.db.begin().await?;
    let Some(old) = find(&mut tx, id).await? else { return failed(&ctx, NOT_YOURS) };
    if old.splits && old.cents != e.cents {
        return failed(&ctx, "Its split has to add up to the amount. Remove the split first");
    }
    let mut moved = old.moved;
    if old.moved && (old.cents, old.date) != (e.cents, e.date) {
        unmove_balance(&mut tx, old.account, old.date, old.cents, old.created).await?;
        moved = move_balance(&mut tx, old.account, e.date, e.cents).await?;
    }
    let account_type: String = sqlx::query_scalar("SELECT account_type FROM accounts WHERE id = $1").bind(old.account).fetch_one(&mut *tx).await?;
    sqlx::query(
        "UPDATE transactions SET posted_date = $2, amount_cents = $3, description_raw = $4, display_name = $4, payee_normalized = $5,
           kind = CASE WHEN category_id IS NULL THEN $6 ELSE kind END, raw = $7, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(e.date)
    .bind(e.cents)
    .bind(&e.name)
    .bind(payees::for_txn(None, &e.name))
    .bind(engine::derive_kind(None, e.cents, &account_type, &e.name))
    .bind(json!({ "balance_moved": moved }))
    .execute(&mut *tx)
    .await?;
    if old.moved {
        rework_balances(&mut tx, old.account).await?;
    }
    classifier::classify_edited(&mut tx, &[id], old.date.min(e.date), old.date.max(e.date)).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/transactions", "Saved"))
}

/// POST /api/v1/transactions/{id}/delete: one you added.
pub async fn delete(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    let Some(old) = find(&mut tx, id).await? else { return failed(&ctx, NOT_YOURS) };
    if old.moved {
        unmove_balance(&mut tx, old.account, old.date, old.cents, old.created).await?;
    }
    sqlx::query("DELETE FROM transactions WHERE id = $1").bind(id).execute(&mut *tx).await?;
    if old.moved {
        rework_balances(&mut tx, old.account).await?;
    }
    // The other side of a transfer it was paired with stands alone again.
    classifier::classify_edited(&mut tx, &[], old.date, old.date).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/transactions", if old.moved { "Deleted, and taken back out of the balance" } else { "Deleted" }))
}
