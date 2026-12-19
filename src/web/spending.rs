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
use crate::util::{month_key, month_start, parse_month, pluralize};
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
            Ok(c) if c >= 0 => Some(c),
            _ => return Ok(ctx.redirect_alert(&back, "Enter the limit as dollars, like 400 or 250.50")),
        }
    };
    spending::set_limit(&mut conn, c.id, month, cents).await?;
    let msg = match cents {
        Some(v) => format!("{}: {} a month from {} on.", c.name, money::format(v), ui::month_label(month)),
        None => format!("Removed the {} limit from {} on.", c.name, ui::month_label(month)),
    };
    Ok(ctx.redirect_notice(&back, &msg))
}


// ---- Income ---------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ConfirmForm {
    category_id: Option<String>,
}

pub async fn confirm(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<ConfirmForm>) -> Res {
    let mut tx = st.db.begin().await?;
    let name: String = sqlx::query_scalar("SELECT name FROM income_sources WHERE id = $1").bind(id).fetch_optional(&mut *tx).await?.or_404()?;
    match sources::confirm(&mut tx, id, f.category_id.and_then(|c| c.parse().ok())).await {
        Ok(()) => {
            tx.commit().await?;
            Ok(ctx.redirect_notice("/income", &format!("Confirmed. Deposits from {name} are now tagged automatically.")))
        }
        Err(e) => Ok(ctx.redirect_alert("/income", &e)),
    }
}

pub async fn dismiss(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let mut tx = st.db.begin().await?;
    let name: String = sqlx::query_scalar("SELECT name FROM income_sources WHERE id = $1").bind(id).fetch_optional(&mut *tx).await?.or_404()?;
    sources::dismiss(&mut tx, id).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/income", &format!("Dismissed {name}.")))
}

pub async fn detect_income(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let found = sources::refresh(&mut conn, ctx.today).await?;
    Ok(ctx.redirect_notice("/income", &format!("Checked your deposits: {} found.", pluralize(found, "regular payer"))))
}
