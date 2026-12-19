//! Manual accounts, account settings and recorded balances. The pages themselves
//! are in the React app (web/); these are the form endpoints it posts to.

use axum::extract::{Path, State};
use axum::Form;
use chrono::NaiveDate;
use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::core::*;
use crate::models::{display_balance, Account, ACCOUNT_TYPES, NOT_SPENDING};
use crate::state::AppState;
use crate::util::parse_iso_date;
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

/// Add a manual account (loans, the HSA, anything SimpleFIN and Plaid can't reach).
pub async fn create(State(st): State<AppState>, ctx: Ctx, Form(f): Form<NewAccount>) -> Res {
    let name: String = f.name.unwrap_or_default().trim().chars().take(80).collect();
    let institution: String = f.institution.unwrap_or_default().trim().chars().take(80).collect();
    let t = f.account_type.unwrap_or_default();
    let cents = money::parse_dollars(f.balance.as_deref().unwrap_or("")).ok();
    let date = f.date.as_deref().and_then(parse_iso_date);
    let error = if name.is_empty() {
        Some("Name is required")
    } else if institution.is_empty() {
        Some("Institution is required")
    } else if !ACCOUNT_TYPES.contains(&t.as_str()) {
        Some("Unknown account type")
    } else if cents.is_none() {
        Some("Enter the balance as dollars, like 12500 or 830.25")
    } else if date.is_none() {
        Some("Pick a date")
    } else {
        None
    };
    if let Some(e) = error {
        return Ok(ctx.redirect_alert("/accounts", e));
    }
    let mut tx = st.db.begin().await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (source_account_id, institution, source_name, account_type, type_locked, is_manual, include_in_spending, display_order, last_new_data_at)
         VALUES ($1, $2, $3, $4, true, true, $5, (SELECT coalesce(max(display_order), 0) + 1 FROM accounts), now()) RETURNING id",
    )
    .bind(format!("manual:{}", Uuid::new_v4()))
    .bind(&institution)
    .bind(&name)
    .bind(&t)
    .bind(!NOT_SPENDING.contains(&t.as_str()))
    .fetch_one(&mut *tx)
    .await?;
    record_balance(&mut tx, id, &t, cents.unwrap(), date.unwrap()).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice(&format!("/accounts/{id}"), &format!("Added {name}.")))
}

#[derive(Deserialize)]
pub struct AccountSettings {
    display_name: Option<String>,
    account_type: Option<String>,
    hidden: Option<String>,
    include_in_spending: Option<String>,
}

pub async fn update(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<AccountSettings>) -> Res {
    let mut conn = st.db.acquire().await?;
    let a = Account::find(&mut conn, id).await?.or_404()?;
    let name: String = f.display_name.unwrap_or_default().trim().chars().take(80).collect();
    let t = f.account_type.filter(|t| !t.is_empty()).unwrap_or_else(|| a.account_type.clone());
    let to = format!("/accounts/{id}");
    if !ACCOUNT_TYPES.contains(&t.as_str()) {
        return Ok(ctx.redirect_alert(&to, "Unknown account type"));
    }
    let display = if name.is_empty() || name == a.source_name { None } else { Some(name) };
    let hidden = f.hidden.as_deref() == Some("1");
    if a.duplicate_of.is_some() && !hidden {
        return Ok(ctx.redirect_alert(&to, "This is a second copy of another account, so it stays hidden to avoid counting it twice. Use \"Count this copy instead\" or \"Not a duplicate\" on the Accounts page."));
    }
    sqlx::query(
        "UPDATE accounts SET display_name = $2, account_type = $3, type_locked = type_locked OR $3 <> account_type, hidden = $4, include_in_spending = $5
         WHERE id = $1",
    )
    .bind(id)
    .bind(display)
    .bind(&t)
    .bind(hidden)
    .bind(f.include_in_spending.as_deref() == Some("1"))
    .execute(&mut *conn)
    .await?;
    Ok(ctx.redirect_notice(&to, "Saved."))
}

#[derive(Deserialize)]
pub struct Arranged {
    id: Uuid,
    name: String,
    account_type: String,
    /// Hide it: it leaves the lists and every total.
    #[serde(default)]
    hidden: bool,
}

#[derive(Deserialize)]
pub struct Arrangement {
    /// Every visible account, in the order to show them; each with its name and type.
    accounts: Vec<Arranged>,
}

/// POST /api/v1/accounts/arrange: renames, re-types and reorders accounts in one go
/// (the Accounts page's Edit mode). All or nothing. Accounts not listed (hidden ones)
/// keep their relative order, after the listed ones.
pub async fn arrange(State(st): State<AppState>, ctx: Ctx, axum::Json(b): axum::Json<Arrangement>) -> Res {
    if b.accounts.is_empty() || b.accounts.len() > 500 {
        return Ok(ctx.redirect_alert("/accounts", "Nothing to save."));
    }
    let mut seen = std::collections::HashSet::new();
    for a in &b.accounts {
        if !seen.insert(a.id) {
            return Ok(ctx.redirect_alert("/accounts", "An account was listed twice."));
        }
        if !ACCOUNT_TYPES.contains(&a.account_type.as_str()) {
            return Ok(ctx.redirect_alert("/accounts", "Unknown account type"));
        }
    }
    let mut tx = st.db.begin().await?;
    for (i, a) in b.accounts.iter().enumerate() {
        let name: String = a.name.trim().chars().take(80).collect();
        // A blank name, or the institution's own name, means "use the institution's name".
        let n = sqlx::query(
            "UPDATE accounts SET display_name = CASE WHEN $2 = '' OR $2 = source_name THEN NULL ELSE $2 END,
                 type_locked = type_locked OR $3 <> account_type, account_type = $3, display_order = $4,
                 hidden = $5 OR duplicate_of IS NOT NULL
             WHERE id = $1",
        )
        .bind(a.id)
        .bind(&name)
        .bind(&a.account_type)
        .bind(i as i32 + 1)
        .bind(a.hidden)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Ok(ctx.redirect_alert("/accounts", "An account no longer exists. Reload and try again."));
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
    tx.commit().await?;
    Ok(ctx.redirect_notice("/accounts", "Accounts saved."))
}

/// POST /accounts/{id}/show: bring a hidden account back into the lists and totals.
pub async fn show(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    let dup: Option<Option<Uuid>> = sqlx::query_scalar("SELECT duplicate_of FROM accounts WHERE id = $1").bind(id).fetch_optional(&mut *conn).await?;
    match dup {
        None => Ok(ctx.redirect_alert("/accounts", "That account no longer exists.")),
        Some(Some(_)) => Ok(ctx.redirect_alert("/accounts", "This is a second copy of another account, so it stays hidden. Use \"Count this copy instead\" or \"Not a duplicate\".")),
        Some(None) => {
            sqlx::query("UPDATE accounts SET hidden = false WHERE id = $1").bind(id).execute(&mut *conn).await?;
            Ok(ctx.redirect_notice("/accounts", "Account shown; it counts in totals again."))
        }
    }
}

/// POST /accounts/{id}/duplicate/swap: count this copy instead of the one it duplicates.
pub async fn use_this_copy(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    let ok = crate::sync::dedupe::swap(&mut tx, id).await?;
    tx.commit().await?;
    Ok(if ok { ctx.redirect_notice("/accounts", "Now counting this copy; the other one is hidden.") } else { ctx.redirect_alert("/accounts", "That account isn't a duplicate.") })
}

/// POST /accounts/{id}/duplicate/separate: they're different accounts after all.
pub async fn not_a_duplicate(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    let ok = crate::sync::dedupe::separate(&mut conn, id).await?;
    Ok(if ok { ctx.redirect_notice("/accounts", "Shown as its own account, and it won't be matched again.") } else { ctx.redirect_alert("/accounts", "That account isn't a duplicate.") })
}

#[derive(Deserialize)]
pub struct BalanceForm {
    balance: Option<String>,
    date: Option<String>,
}

/// Records a balance for a manual account on a date, replacing that day's. Typed as shown (amount owed for loans).
pub async fn balances(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<BalanceForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    let a = Account::find(&mut conn, id).await?.or_404()?;
    let to = format!("/accounts/{id}");
    if !a.is_manual {
        return Ok(ctx.redirect_alert(&to, "Balances can only be entered for manual accounts"));
    }
    let Ok(cents) = money::parse_dollars(f.balance.as_deref().unwrap_or("")) else {
        return Ok(ctx.redirect_alert(&to, "Enter the balance as dollars, like 12500 or 830.25"));
    };
    let Some(date) = f.date.as_deref().and_then(parse_iso_date) else { return Ok(ctx.redirect_alert(&to, "Pick a date")) };
    record_balance(&mut conn, id, &a.account_type, cents, date).await?;
    Ok(ctx.redirect_notice(&to, "Balance saved."))
}
