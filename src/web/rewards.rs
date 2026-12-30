//! What each credit card gives back by category.

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::core::*;
use crate::models::Category;
use crate::rewards::{self, Saved};
use crate::state::AppState;
use crate::util::typed_name;

/// GET /api/v1/cards
pub async fn cards(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let cats = Category::all(&mut conn).await?;
    let catalog = rewards::catalog(&mut conn, st.http.as_ref(), chrono::Utc::now()).await?;
    let presets = rewards::presets(&catalog, &cats);
    let cards = rewards::cards(&mut conn, &cats, &catalog, &presets).await?;
    Ok(Json(json!({ "today": ctx.today, "cards": cards, "presets": presets })).into_response())
}

#[derive(Deserialize)]
pub struct Body {
    rewards: Option<Saved>,
}

/// POST /api/v1/cards/{id}: which card it is, or your own rates. Nothing: back to what its name says.
pub async fn save(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Json(b): Json<Body>) -> Res {
    let refuse = |why: &str| Ok(ctx.redirect_alert("/accounts", why));
    let mut tx = st.db.begin().await?;
    let mut value = None;
    if let Some(mut s) = b.rewards {
        if !(s.point_cents > 0.0 && s.point_cents <= 100.0) {
            return refuse("Enter what a point is worth in cents, like 1 or 1.5");
        }
        if let Some(p) = &s.preset {
            if !rewards::catalog(&mut tx, st.http.as_ref(), chrono::Utc::now()).await?.cards.iter().any(|k| k.key == *p) {
                return refuse("Pick which card it is");
            }
            (s.base, s.rates) = (0.0, vec![]);
        }
        let percent = |r: f64| (0.0..=100.0).contains(&r);
        if !percent(s.base) || !s.rates.iter().all(|r| percent(r.rate)) {
            return refuse("Each rate needs to be from 0 to 100");
        }
        if s.rates.len() > 50 {
            return refuse("That's more rates than a card can have here (50)");
        }
        let cats = Category::all(&mut tx).await?;
        for r in &mut s.rates {
            r.at = typed_name(&r.at).chars().take(60).collect();
            r.limit = typed_name(&r.limit).chars().take(60).collect();
            let mut seen = std::collections::HashSet::new();
            r.category_ids.retain(|c| seen.insert(*c));
            if r.category_ids.is_empty() && r.at.is_empty() {
                return refuse("Pick a category for each rate");
            }
            if !r.category_ids.iter().all(|id| cats.iter().any(|c| c.id == *id && c.kind == "expense")) {
                return refuse("Pick from your spending categories");
            }
            if matches!((r.from, r.until), (Some(f), Some(u)) if f > u) {
                return refuse("A rate can't end before it starts");
            }
        }
        value = Some(json!(s));
    }
    // On its other copies too, so there's one answer whichever is shown.
    let n = sqlx::query("UPDATE accounts SET card_rewards = $2 WHERE account_type = 'credit_card' AND id = $1").bind(id).bind(&value).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return refuse("That card no longer exists");
    }
    sqlx::query("UPDATE accounts SET card_rewards = $2 WHERE duplicate_of = $1").bind(id).bind(&value).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/accounts", "Rates saved"))
}
