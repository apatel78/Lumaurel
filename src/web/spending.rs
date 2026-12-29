//! Soft spending limits and income payers. The pages are in the React app (web/);
//! these are the form endpoints it posts to.

use axum::extract::{Path, State};
use axum::Form;
use serde::Deserialize;

use super::core::*;
use crate::income::sources;
use crate::models::Category;
use crate::spending;
use crate::state::AppState;
use crate::util::{month_key, month_start, parse_month};
use crate::{money, ui};

#[derive(Deserialize)]
pub struct LimitBody {
    category_id: Option<i64>,
    month: Option<String>,
    limit: Option<String>,
}

/// Sets (or with an empty amount, removes) a category's limit from this month on.
pub async fn set_limit(State(st): State<AppState>, ctx: Ctx, Form(f): Form<LimitBody>) -> Res {
    let month = f.month.as_deref().and_then(parse_month).unwrap_or_else(|| month_start(ctx.today));
    let back = ctx.back_or(&format!("/spending?month={}", month_key(month)));
    let mut conn = st.db.acquire().await?;
    let c = Category::find(&mut conn, f.category_id.unwrap_or(0)).await?.or_404()?;
    if c.kind != "expense" {
        return Ok(ctx.redirect_alert(&back, "Limits are for spending categories"));
    }
    let raw = f.limit.unwrap_or_default();
    let cents = if raw.trim().is_empty() {
        None
    } else {
        match money::parse_dollars(&raw) {
            Ok(c) if c > 0 => Some(c),
            _ => return Ok(ctx.redirect_alert(&back, "Enter a limit above zero, like 400, or leave it empty")),
        }
    };
    spending::set_limit(&mut conn, c.id, month, cents).await?;
    // A limit set for a later month takes over then, so don't claim "on".
    let next: Option<chrono::NaiveDate> = sqlx::query_scalar("SELECT min(effective_from) FROM budgets WHERE category_id = $1 AND effective_from > $2")
        .bind(c.id)
        .bind(month)
        .fetch_one(&mut *conn)
        .await?;
    let span = match next {
        Some(n) => format!("from {} until {}, when the next limit starts", ui::month_label(month), ui::month_label(n)),
        None => format!("from {} on", ui::month_label(month)),
    };
    let msg = match cents {
        Some(v) => format!("{}: {} a month {span}", c.name, money::format(v)),
        None => format!("Removed the {} limit {span}", c.name),
    };
    Ok(ctx.redirect_notice(&back, &msg))
}


#[derive(Deserialize)]
pub struct BudgetForm {
    month: Option<String>,
    limit: Option<String>,
}

/// POST /spending/budget: one amount for the whole month (empty removes it).
pub async fn set_budget(State(st): State<AppState>, ctx: Ctx, Form(f): Form<BudgetForm>) -> Res {
    let back = ctx.back_or("/spending");
    let raw = f.limit.unwrap_or_default();
    let cents = match money::parse_dollars(&raw) {
        _ if raw.trim().is_empty() => None,
        Ok(c) if c > 0 => Some(c),
        Ok(_) => return Ok(ctx.redirect_alert(&back, "Enter a budget above zero, like 3000, or leave it empty")),
        Err(_) => return Ok(ctx.redirect_alert(&back, "Enter the budget as dollars, like 3000. That one isn't a number or is too large")),
    };
    let month = f.month.as_deref().and_then(parse_month).unwrap_or_else(|| month_start(ctx.today));
    let mut conn = st.db.acquire().await?;
    spending::set_monthly_budget(&mut conn, month, cents).await?;
    let msg = match cents {
        Some(v) => format!("Monthly budget: {} from {} on", money::format(v), ui::month_label(month)),
        None => format!("Monthly budget removed from {} on", ui::month_label(month)),
    };
    Ok(ctx.redirect_notice(&back, &msg))
}

#[derive(Deserialize)]
pub struct FeaturedForm {
    /// Ids with commas between, "none" for uncategorized. Empty goes back to the biggest.
    categories: Option<String>,
}

/// POST /spending/featured: which categories Overview shows.
pub async fn set_featured(State(st): State<AppState>, ctx: Ctx, Form(f): Form<FeaturedForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    let cats = Category::all(&mut conn).await?;
    let mut ids: Vec<i64> = vec![];
    for part in f.categories.unwrap_or_default().split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let id = if part == "none" { Some(0) } else { part.parse().ok().filter(|id| cats.iter().any(|c| c.id == *id && c.kind == "expense")) };
        let Some(id) = id else { return Ok(ctx.redirect_alert("/", "Pick from your spending categories")) };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    spending::set_featured(&mut conn, &ids).await?;
    Ok(ctx.redirect_notice("/", "Saved"))
}

// ---- Income ---------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ConfirmForm {
    category_id: Option<String>,
}

pub async fn confirm(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<ConfirmForm>) -> Res {
    let mut tx = st.db.begin().await?;
    let (name, payee): (String, String) = sqlx::query_as("SELECT name, payee_normalized FROM income_sources WHERE id = $1").bind(id).fetch_optional(&mut *tx).await?.or_404()?;
    let name = crate::categorize::payees::recase(name, &payee);
    match sources::confirm(&mut tx, id, f.category_id.and_then(|c| c.parse().ok())).await {
        Ok(()) => {
            tx.commit().await?;
            Ok(ctx.redirect_notice("/income", &format!("Confirmed. Deposits from {name} are now tagged automatically")))
        }
        Err(e) => Ok(ctx.redirect_alert("/income", &e)),
    }
}

pub async fn remove_payer(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let mut tx = st.db.begin().await?;
    let (name, payee): (String, String) = sqlx::query_as("SELECT name, payee_normalized FROM income_sources WHERE id = $1").bind(id).fetch_optional(&mut *tx).await?.or_404()?;
    let name = crate::categorize::payees::recase(name, &payee);
    sources::remove(&mut tx, id).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/income", &format!("Removed {name}")))
}

#[derive(Deserialize)]
pub struct PayerForm {
    payee: String,
    #[serde(default)]
    name: String,
    category_id: Option<String>,
}

pub async fn add_payer(State(st): State<AppState>, ctx: Ctx, Form(f): Form<PayerForm>) -> Res {
    let mut tx = st.db.begin().await?;
    match sources::add(&mut tx, &f.payee, &f.name, f.category_id.and_then(|c| c.parse().ok()), ctx.today).await {
        Ok(()) => {
            tx.commit().await?;
            Ok(ctx.redirect_notice("/income", "Added. Their deposits are now tagged automatically"))
        }
        Err(e) => Ok(ctx.redirect_alert("/income", &e)),
    }
}
