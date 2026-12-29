//! Manual accounts, account settings and recorded balances. The pages themselves
//! are in the React app (web/); these are the form endpoints it posts to.

use axum::extract::{Path, State};
use axum::Form;
use chrono::NaiveDate;
use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::core::*;
use crate::categorize::classifier;
use crate::investments::report;
use crate::models::{display_balance, Account, ACCOUNT_TYPES, LIABILITIES, NOT_SPENDING};
use crate::state::AppState;
use crate::util::{date_problem, parse_iso_date, typed_name};
use crate::money;

#[derive(Deserialize)]
pub struct NewAccount {
    name: Option<String>,
    institution: Option<String>,
    account_type: Option<String>,
    balance: Option<String>,
    date: Option<String>,
}

async fn record_balance(db: &mut PgConnection, id: Uuid, account_type: &str, display_cents: i64, date: NaiveDate) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source, recorded_at) VALUES ($1, $2, $3, 'manual', now())
         ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents, source = excluded.source, recorded_at = excluded.recorded_at",
    )
    .bind(id)
    .bind(date)
    .bind(display_balance(account_type, display_cents))
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE accounts SET last_new_data_at = now() WHERE id = $1").bind(id).execute(db).await?;
    Ok(())
}

/// A balance is stored negative when owed. When a hand-kept account changes to or from
/// a card or loan, flip its balances so the number you typed stays the same.
async fn keep_shown_balance(db: &mut PgConnection, id: Uuid, new_type: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE balance_snapshots b SET balance_cents = -b.balance_cents FROM accounts a
         WHERE a.id = $1 AND b.account_id = a.id AND a.is_manual AND (a.account_type = ANY($3)) <> ($2 = ANY($3))",
    )
    .bind(id)
    .bind(new_type)
    .bind(LIABILITIES.to_vec())
    .execute(db)
    .await?;
    Ok(())
}

/// POST /accounts/{id}/delete: removes an account you added by hand, with its history.
pub async fn delete(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    let manual: Option<bool> = sqlx::query_scalar("SELECT is_manual FROM accounts WHERE id = $1").bind(id).fetch_optional(&mut *tx).await?;
    if manual != Some(true) {
        return Ok(ctx.redirect_alert("/accounts", "Only accounts you added by hand can be deleted"));
    }
    // A copy that was hidden in favor of this one counts again.
    sqlx::query("UPDATE accounts SET hidden = false, duplicate_of = NULL WHERE duplicate_of = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM accounts WHERE id = $1").bind(id).execute(&mut *tx).await?;
    crate::income::sources::refresh(&mut tx, ctx.today).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/accounts", "Account deleted"))
}

/// Inserts an account you keep by hand and returns its id.
pub async fn insert_manual(db: &mut PgConnection, name: &str, institution: &str, account_type: &str) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO accounts (source_account_id, institution, source_name, account_type, type_locked, is_manual, include_in_spending, display_order, last_new_data_at)
         VALUES ($1, $2, $3, $4, true, true, $5, (SELECT coalesce(max(display_order), 0) + 1 FROM accounts), now()) RETURNING id",
    )
    .bind(format!("manual:{}", Uuid::new_v4()))
    .bind(institution)
    .bind(name)
    .bind(account_type)
    .bind(!NOT_SPENDING.contains(&account_type))
    .fetch_one(db)
    .await
}

/// Add a manual account (loans, the HSA, anything SimpleFIN and Plaid can't reach).
pub async fn create(State(st): State<AppState>, ctx: Ctx, Form(f): Form<NewAccount>) -> Res {
    let name: String = typed_name(&f.name.unwrap_or_default()).chars().take(80).collect();
    let institution: String = typed_name(&f.institution.unwrap_or_default()).chars().take(80).collect();
    let t = f.account_type.unwrap_or_default();
    let cents = money::parse_dollars(f.balance.as_deref().unwrap_or("")).ok();
    let date = f.date.as_deref().and_then(parse_iso_date);
    let error = if name.is_empty() {
        Some("Name is required")
    } else if institution.is_empty() {
        Some("Institution is required")
    } else if !ACCOUNT_TYPES.contains(&t.as_str()) {
        Some("Pick what kind of account it is")
    } else if cents.is_none() {
        Some("Enter the balance as dollars, like 12500 or 830.25")
    } else if date.is_none() {
        Some(date_problem(f.date.as_deref().unwrap_or("")))
    } else if date.is_some_and(|d| d > ctx.today) {
        Some("A balance can't be dated in the future")
    } else {
        None
    };
    if let Some(e) = error {
        return Ok(ctx.redirect_alert("/accounts", e));
    }
    let mut tx = st.db.begin().await?;
    let id = insert_manual(&mut tx, &name, &institution, &t).await?;
    record_balance(&mut tx, id, &t, cents.unwrap(), date.unwrap()).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice(&format!("/accounts/{id}"), &format!("Added {name}")))
}

#[derive(Deserialize)]
pub struct AccountSettings {
    display_name: Option<String>,
    account_type: Option<String>,
    hidden: Option<String>,
    include_in_spending: Option<String>,
}

pub async fn update(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<AccountSettings>) -> Res {
    let mut conn = st.db.begin().await?;
    let a = Account::find(&mut conn, id).await?.or_404()?;
    let name: String = typed_name(&f.display_name.unwrap_or_else(|| a.display_name.clone().unwrap_or_default())).chars().take(80).collect();
    let t = f.account_type.filter(|t| !t.is_empty()).unwrap_or_else(|| a.account_type.clone());
    let to = format!("/accounts/{id}");
    if !ACCOUNT_TYPES.contains(&t.as_str()) {
        return Ok(ctx.redirect_alert(&to, "Pick what kind of account it is"));
    }
    let display = if name.is_empty() || name == a.source_name { None } else { Some(name) };
    // Left out: not changed (an account page opened a while ago sends only what you changed on it).
    let hidden = f.hidden.as_deref().map_or(a.hidden, |v| v == "1");
    if a.duplicate_of.is_some() && !hidden {
        return Ok(ctx.redirect_alert(&to, "This is a second copy of another account, so it stays hidden to avoid counting it twice. Use \"Not a duplicate\" on the Accounts page to count both"));
    }
    keep_shown_balance(&mut conn, id, &t).await?;
    sqlx::query(
        "UPDATE accounts SET display_name = $2, account_type = $3, type_locked = type_locked OR $3 <> account_type, hidden = $4,
           -- Turned into a day-to-day account (or back), it takes that type's default, unless you chose here.
           include_in_spending = CASE WHEN $5::boolean IS NOT NULL AND $5 <> include_in_spending THEN $5
             WHEN (account_type = ANY($6)) <> ($3 = ANY($6)) THEN NOT ($3 = ANY($6)) ELSE coalesce($5, include_in_spending) END
         WHERE id = $1",
    )
    .bind(id)
    .bind(display)
    .bind(&t)
    .bind(hidden)
    .bind(f.include_in_spending.as_deref().map(|v| v == "1"))
    .bind(&NOT_SPENDING[..])
    .execute(&mut *conn)
    .await?;
    if t != a.account_type {
        // Whether money out of it is spending, a trade or a transfer depends on the type, for its whole history.
        classifier::classify_range(&mut conn, None, None).await?;
    }
    conn.commit().await?;
    Ok(ctx.redirect_notice(&to, "Saved"))
}

#[derive(Deserialize)]
pub struct Arranged {
    id: Uuid,
    /// These three are sent only when you changed them. Dragging sends just the order, so a page opened a while ago
    /// can't put an old name or type back, or bring back an account you've hidden since.
    name: Option<String>,
    account_type: Option<String>,
    /// Hide it: it leaves the lists and every total.
    hidden: Option<bool>,
}

#[derive(Deserialize)]
pub struct Arrangement {
    /// Every visible account, in the order to show them.
    accounts: Vec<Arranged>,
}

/// POST /api/v1/accounts/arrange: renames, re-types and reorders accounts in one go
/// (the Accounts page's Edit mode). All or nothing. Accounts not listed (hidden ones)
/// keep their relative order, after the listed ones.
pub async fn arrange(State(st): State<AppState>, ctx: Ctx, axum::Json(b): axum::Json<Arrangement>) -> Res {
    if b.accounts.is_empty() || b.accounts.len() > 500 {
        return Ok(ctx.redirect_alert("/accounts", "Nothing to save"));
    }
    let mut seen = std::collections::HashSet::new();
    for a in &b.accounts {
        if !seen.insert(a.id) {
            return Ok(ctx.redirect_alert("/accounts", "An account was listed twice"));
        }
        if a.account_type.as_ref().is_some_and(|t| !ACCOUNT_TYPES.contains(&t.as_str())) {
            return Ok(ctx.redirect_alert("/accounts", "Pick what kind of account it is"));
        }
    }
    let mut tx = st.db.begin().await?;
    let types: std::collections::HashMap<Uuid, String> = sqlx::query_as("SELECT id, account_type FROM accounts").fetch_all(&mut *tx).await?.into_iter().collect();
    for (i, a) in b.accounts.iter().enumerate() {
        let name: Option<String> = a.name.as_ref().map(|n| typed_name(n).chars().take(80).collect());
        if let Some(t) = &a.account_type {
            keep_shown_balance(&mut tx, a.id, t).await?;
        }
        // A blank name, or the institution's own name, means "use the institution's name".
        let n = sqlx::query(
            "UPDATE accounts SET display_name = CASE WHEN $2::text IS NULL THEN display_name WHEN $2 = '' OR $2 = source_name THEN NULL ELSE $2 END,
                 -- A type that isn't day-to-day spending turned into one that is (or back) takes that type's default.
                 include_in_spending = CASE WHEN (account_type = ANY($6)) <> (coalesce($3, account_type) = ANY($6)) THEN NOT ($3 = ANY($6)) ELSE include_in_spending END,
                 type_locked = type_locked OR coalesce($3, account_type) <> account_type, account_type = coalesce($3, account_type), display_order = $4,
                 hidden = coalesce($5, hidden) OR duplicate_of IS NOT NULL
             WHERE id = $1",
        )
        .bind(a.id)
        .bind(&name)
        .bind(&a.account_type)
        .bind(i as i32 + 1)
        .bind(a.hidden)
        .bind(&NOT_SPENDING[..])
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Ok(ctx.redirect_alert("/accounts", "An account no longer exists. Reload and try again"));
        }
    }
    let ids: Vec<Uuid> = b.accounts.iter().map(|a| a.id).collect();
    sqlx::query(
        "UPDATE accounts a SET display_order = $2 + r.n FROM (
             SELECT id, row_number() OVER (ORDER BY display_order, created_at)::int AS n FROM accounts WHERE NOT (id = ANY($1))
         ) r WHERE a.id = r.id",
    )
    .bind(&ids)
    .bind(ids.len() as i32)
    .execute(&mut *tx)
    .await?;
    if b.accounts.iter().any(|a| a.account_type.is_some() && a.account_type.as_ref() != types.get(&a.id)) {
        classifier::classify_range(&mut tx, None, None).await?;
    }
    tx.commit().await?;
    Ok(ctx.redirect_notice("/accounts", "Accounts saved"))
}

/// POST /accounts/{id}/show: bring a hidden account back into the lists and totals.
pub async fn show(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    let dup: Option<Option<Uuid>> = sqlx::query_scalar("SELECT duplicate_of FROM accounts WHERE id = $1").bind(id).fetch_optional(&mut *conn).await?;
    match dup {
        None => Ok(ctx.redirect_alert("/accounts", "That account no longer exists")),
        Some(Some(_)) => Ok(ctx.redirect_alert("/accounts", "This is a second copy of another account, so it stays hidden. Use \"Not a duplicate\" to count both")),
        Some(None) => {
            sqlx::query("UPDATE accounts SET hidden = false WHERE id = $1").bind(id).execute(&mut *conn).await?;
            Ok(ctx.redirect_notice("/accounts", "Account shown; it counts in totals again"))
        }
    }
}

/// POST /accounts/{id}/duplicate/swap: count this copy instead of the one it duplicates.
pub async fn use_this_copy(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    let ok = crate::sync::dedupe::swap(&mut tx, id).await?;
    // Either copy can have its own type, and only what counts is sorted.
    classifier::classify_range(&mut tx, None, None).await?;
    tx.commit().await?;
    Ok(if ok { ctx.redirect_notice("/accounts", "Now counting this copy; the other one is hidden") } else { ctx.redirect_alert("/accounts", "That account isn't a duplicate") })
}

#[derive(Deserialize)]
pub struct DuplicateForm {
    keep: Uuid,
    duplicate: Uuid,
}

/// POST /accounts/duplicate/add: you say two accounts are the same one the matcher missed.
pub async fn mark_duplicate(State(st): State<AppState>, ctx: Ctx, Form(f): Form<DuplicateForm>) -> Res {
    let mut tx = st.db.begin().await?;
    let r = crate::sync::dedupe::mark(&mut tx, f.keep, f.duplicate).await?;
    tx.commit().await?;
    Ok(match r {
        Ok(()) => ctx.redirect_notice("/accounts", "Linked. The counted account now has the data from both"),
        Err(why) => ctx.redirect_alert("/accounts", why),
    })
}

/// POST /accounts/duplicate/different: two that look alike aren't the same, so don't ask again.
pub async fn different_accounts(State(st): State<AppState>, ctx: Ctx, Form(f): Form<DuplicateForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    crate::sync::dedupe::not_same(&mut conn, f.keep, f.duplicate).await?;
    Ok(ctx.redirect_notice("/accounts", "Kept as two accounts"))
}

/// POST /accounts/{id}/duplicate/separate: they're different accounts after all.
pub async fn not_a_duplicate(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    let ok = crate::sync::dedupe::separate(&mut conn, id).await?;
    classifier::classify_range(&mut conn, None, None).await?;
    Ok(if ok { ctx.redirect_notice("/accounts", "Shown as its own account, and it won't be matched again") } else { ctx.redirect_alert("/accounts", "That account isn't a duplicate") })
}

#[derive(Deserialize)]
pub struct BalanceForm {
    balance: Option<String>,
    date: Option<String>,
    was: Option<String>,
}

/// Records a balance for a manual account on a date, replacing that day's. Typed as shown (amount owed for loans).
/// `was` is the day of one being changed: it moves to the new date.
pub async fn balances(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<BalanceForm>) -> Res {
    let mut tx = st.db.begin().await?;
    let a = Account::find(&mut tx, id).await?.or_404()?;
    let to = format!("/accounts/{id}");
    if !a.is_manual {
        return Ok(ctx.redirect_alert(&to, "Balances can only be entered for manual accounts"));
    }
    let Ok(cents) = money::parse_dollars(f.balance.as_deref().unwrap_or("")) else {
        return Ok(ctx.redirect_alert(&to, "Enter the balance as dollars, like 12500 or 830.25"));
    };
    let Some(date) = f.date.as_deref().and_then(parse_iso_date) else { return Ok(ctx.redirect_alert(&to, date_problem(f.date.as_deref().unwrap_or("")))) };
    if date > ctx.today {
        return Ok(ctx.redirect_alert(&to, "A balance can't be dated in the future"));
    }
    if let Some(was) = f.was.as_deref().and_then(parse_iso_date).filter(|w| *w != date) {
        let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM balance_snapshots WHERE account_id = $1 AND as_of_date = $2)").bind(id).bind(date).fetch_one(&mut *tx).await?;
        if taken {
            return Ok(ctx.redirect_alert(&to, "There's already a balance on that day. Change that one instead"));
        }
        sqlx::query("DELETE FROM balance_snapshots WHERE account_id = $1 AND as_of_date = $2").bind(id).bind(was).execute(&mut *tx).await?;
    }
    record_balance(&mut tx, id, &a.account_type, cents, date).await?;
    super::by_hand::rework_balances(&mut tx, id).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice(&to, "Balance saved"))
}

/// POST /accounts/{id}/balances/delete: takes one recorded balance (by its date) off a manual account.
pub async fn delete_balance(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<BalanceForm>) -> Res {
    let to = format!("/accounts/{id}");
    let Some(date) = f.date.as_deref().and_then(parse_iso_date) else { return Ok(ctx.redirect_alert(&to, date_problem(f.date.as_deref().unwrap_or("")))) };
    let mut tx = st.db.begin().await?;
    let n = sqlx::query("DELETE FROM balance_snapshots b USING accounts a WHERE b.account_id = $1 AND b.as_of_date = $2 AND a.id = b.account_id AND a.is_manual")
        .bind(id)
        .bind(date)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    super::by_hand::rework_balances(&mut tx, id).await?;
    tx.commit().await?;
    Ok(if n == 0 { ctx.redirect_alert(&to, "That balance is already gone") } else { ctx.redirect_notice(&to, "Balance deleted") })
}

#[derive(Deserialize)]
pub struct CloseForm {
    /// Empty: it isn't closed after all.
    closed_on: Option<String>,
}

/// POST /accounts/{id}/close: the day you closed an account. It leaves the lists and today's totals, and keeps its history.
pub async fn close(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<CloseForm>) -> Res {
    let to = format!("/accounts/{id}");
    let raw = f.closed_on.unwrap_or_default();
    let day = parse_iso_date(raw.trim());
    if !raw.trim().is_empty() && day.is_none() {
        return Ok(ctx.redirect_alert(&to, date_problem(&raw)));
    }
    if day.is_some_and(|d| d > ctx.today) {
        return Ok(ctx.redirect_alert(&to, "Pick the day it closed, today or earlier"));
    }
    sqlx::query_scalar::<_, Uuid>("UPDATE accounts SET closed_on = $2 WHERE id = $1 RETURNING id").bind(id).bind(day).fetch_optional(&st.db).await?.or_404()?;
    Ok(ctx.redirect_notice(&to, if day.is_some() { "Closed. Its history stays, and it no longer counts in today's totals" } else { "Open again" }))
}

#[derive(Deserialize)]
pub struct LoanForm {
    rate: Option<String>,
    payment: Option<String>,
}

/// POST /accounts/{id}/loan: the interest rate and monthly payment, for the payoff estimate. Empty clears.
pub async fn loan_terms(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<LoanForm>) -> Res {
    let to = format!("/accounts/{id}");
    let rate = f.rate.unwrap_or_default().trim().trim_end_matches('%').to_string();
    let payment = f.payment.unwrap_or_default().trim().to_string();
    // A percentage to two decimals parses like dollars and cents: "6.5" is 650 basis points.
    let bps = match money::parse_dollars(&rate) {
        _ if rate.is_empty() => None,
        Ok(v) if (0..=10_000).contains(&v) => Some(v as i32),
        _ => return Ok(ctx.redirect_alert(&to, "Enter the rate as a percentage, like 6.5")),
    };
    let cents = match money::parse_dollars(&payment) {
        _ if payment.is_empty() => None,
        Ok(v) if v > 0 => Some(v),
        _ => return Ok(ctx.redirect_alert(&to, "Enter the monthly payment as dollars, like 350")),
    };
    let n = sqlx::query("UPDATE accounts SET interest_rate_bps = $2, monthly_payment_cents = $3 WHERE id = $1 AND account_type = 'loan'")
        .bind(id)
        .bind(bps)
        .bind(cents)
        .execute(&st.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Ok(ctx.redirect_alert(&to, "That isn't a loan"));
    }
    Ok(ctx.redirect_notice(&to, "Loan terms saved"))
}

#[derive(Deserialize)]
pub struct ApyForm {
    rate: Option<String>,
}

/// POST /accounts/{id}/apy: the rate a high-yield savings account pays, typed by hand. Empty clears it.
pub async fn set_apy(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<ApyForm>) -> Res {
    let to = format!("/accounts/{id}");
    let rate = f.rate.unwrap_or_default().trim().trim_end_matches('%').trim().to_string();
    let bps = match money::parse_dollars(&rate) {
        _ if rate.is_empty() => None,
        Ok(v) if (1..=10_000).contains(&v) => Some(v as i32),
        _ => return Ok(ctx.redirect_alert(&to, "Enter the rate as a percentage, like 3.8")),
    };
    if bps.is_some_and(|b| b > 2_500) && !st_is_loan(&st.db, id).await? {
        return Ok(ctx.redirect_alert(&to, "Enter the APY as a percentage, like 3.8"));
    }
    let n = sqlx::query("UPDATE accounts SET interest_rate_bps = $2 WHERE id = $1 AND account_type <> 'credit_card'")
        .bind(id)
        .bind(bps)
        .execute(&st.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Ok(ctx.redirect_alert(&to, "Cards don't earn interest, so there's no rate to set"));
    }
    Ok(ctx.redirect_notice(&to, if bps.is_some() { "Rate saved" } else { "Rate cleared" }))
}

#[derive(Deserialize)]
pub struct CostForm {
    security_id: i64,
    cost: Option<String>,
}

/// POST /accounts/{id}/cost: what you paid in total for a position no source sends a cost for. Empty clears it.
pub async fn set_cost(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<CostForm>) -> Res {
    let to = format!("/accounts/{id}");
    let typed = f.cost.unwrap_or_default();
    let mut conn = st.db.acquire().await?;
    if typed.trim().is_empty() {
        // The other copy of the account may be the one it was typed on.
        sqlx::query("DELETE FROM holding_costs WHERE security_id = $2 AND account_id IN (SELECT id FROM accounts WHERE id = $1 OR duplicate_of = $1)")
            .bind(id)
            .bind(f.security_id)
            .execute(&mut *conn)
            .await?;
        return Ok(ctx.redirect_notice(&to, "Cost cleared"));
    }
    let cents = match money::parse_dollars(&typed) {
        Ok(v) if v >= 0 => v,
        _ => return Ok(ctx.redirect_alert(&to, "Enter the total you paid in dollars, like 1250.00")),
    };
    let held = report::holdings(&mut conn, &[id], ctx.today).await?.into_iter().find(|h| h.security_id == f.security_id && h.security_type != "cash");
    let quantity = held.as_ref().and_then(|h| h.quantity.parse::<rust_decimal::Decimal>().ok()).filter(|q| q.is_sign_positive() && !q.is_zero());
    let (Some(held), Some(quantity)) = (held, quantity) else {
        return Ok(ctx.redirect_alert(&to, "This account doesn't hold that any more"));
    };
    if held.cost_basis_cents.is_some() && held.cost_from.is_none() {
        return Ok(ctx.redirect_alert(&to, "Your institution already sends the cost for this one"));
    }
    sqlx::query(
        "INSERT INTO holding_costs (account_id, security_id, cost_cents, quantity, set_on) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (account_id, security_id) DO UPDATE SET cost_cents = excluded.cost_cents, quantity = excluded.quantity, set_on = excluded.set_on",
    )
    .bind(id)
    .bind(f.security_id)
    .bind(cents)
    .bind(quantity)
    .bind(ctx.today)
    .execute(&mut *conn)
    .await?;
    Ok(ctx.redirect_notice(&to, "Cost saved"))
}

async fn st_is_loan(db: &sqlx::PgPool, id: Uuid) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>("SELECT account_type = 'loan' FROM accounts WHERE id = $1").bind(id).fetch_optional(db).await?.unwrap_or(false))
}
