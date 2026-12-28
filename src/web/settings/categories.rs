//! Category form endpoints the React app posts to.

use axum::extract::{Path, State};
use axum::Form;
use serde::Deserialize;

use crate::web::core::*;
use crate::categorize::classifier;
use crate::models::Category;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct CategoryForm {
    name: Option<String>,
    kind: Option<String>,
    color: Option<String>,
    /// An emoji or short symbol shown in place of the color dot. Empty clears it.
    icon: Option<String>,
}

/// The icon to save: None for blank, an error for anything that isn't a short symbol.
fn category_icon(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let icon = raw.unwrap_or_default().trim();
    if icon.is_empty() {
        Ok(None)
    } else if icon.chars().count() > 12 || icon.chars().any(char::is_whitespace) {
        Err("An icon is a single emoji or symbol")
    } else {
        Ok(Some(icon.to_string()))
    }
}

/// A "#rrggbb" color, the only form that reaches a style attribute.
fn valid_color(c: &str) -> bool {
    let b = c.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|x| x.is_ascii_hexdigit())
}

async fn name_taken(conn: &mut sqlx::PgConnection, name: &str, except: Option<i64>) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE lower(name) = lower($1) AND id IS DISTINCT FROM $2)")
        .bind(name)
        .bind(except)
        .fetch_one(conn)
        .await
}

fn category_problem(name: &str, color: &str) -> Option<String> {
    if name.is_empty() {
        Some("Enter a name".into())
    } else if name.chars().count() > 40 {
        Some("Names are at most 40 characters".into())
    } else if !valid_color(color) {
        Some("Pick a color".into())
    } else {
        None
    }
}

pub async fn create_category(State(st): State<AppState>, ctx: Ctx, Form(f): Form<CategoryForm>) -> Res {
    let name = f.name.unwrap_or_default().trim().to_string();
    let color = f.color.unwrap_or_default().to_lowercase();
    let kind = f.kind.unwrap_or_default();
    let to = "/settings/categories";
    if let Some(p) = category_problem(&name, &color) {
        return Ok(ctx.redirect_alert(to, &p));
    }
    // Transfers are built in and detected automatically; categories are for spending and income.
    if !["expense", "income"].contains(&kind.as_str()) {
        return Ok(ctx.redirect_alert(to, "Pick Spending or Income"));
    }
    let icon = match category_icon(f.icon.as_deref()) {
        Ok(i) => i,
        Err(e) => return Ok(ctx.redirect_alert(to, e)),
    };
    let mut conn = st.db.acquire().await?;
    if name_taken(&mut conn, &name, None).await? {
        return Ok(ctx.redirect_alert(to, &format!("“{name}” already exists")));
    }
    sqlx::query(
        "INSERT INTO categories (name, kind, color, icon, sort_order)
         VALUES ($1, $2, $3, $4, (SELECT coalesce(max(sort_order), 0) + 10 FROM categories))",
    )
        .bind(&name)
        .bind(&kind)
        .bind(&color)
        .bind(&icon)
        .execute(&mut *conn)
        .await?;
    Ok(ctx.redirect_notice(to, &format!("Added {name}")))
}

pub async fn update_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<CategoryForm>) -> Res {
    let name = f.name.unwrap_or_default().trim().to_string();
    let color = f.color.unwrap_or_default().to_lowercase();
    let to = "/settings/categories";
    if let Some(p) = category_problem(&name, &color) {
        return Ok(ctx.redirect_alert(to, &p));
    }
    let icon = match category_icon(f.icon.as_deref()) {
        Ok(i) => i,
        Err(e) => return Ok(ctx.redirect_alert(to, e)),
    };
    let mut conn = st.db.acquire().await?;
    let c = Category::find(&mut conn, id).await?.or_404()?;
    if name_taken(&mut conn, &name, Some(id)).await? {
        return Ok(ctx.redirect_alert(to, &format!("“{name}” already exists")));
    }
    // No icon field at all (an older form) leaves the icon as it was.
    let icon = if f.icon.is_some() { icon } else { c.icon };
    sqlx::query("UPDATE categories SET name = $2, color = $3, icon = $4 WHERE id = $1")
        .bind(id)
        .bind(&name)
        .bind(&color)
        .bind(&icon)
        .execute(&mut *conn)
        .await?;
    Ok(ctx.redirect_notice(to, "Saved"))
}

#[derive(Deserialize)]
pub struct Order {
    ids: Vec<i64>,
}

/// Saves the order you dragged one kind's categories into; pickers and lists follow it.
pub async fn arrange_categories(State(st): State<AppState>, ctx: Ctx, axum::Json(o): axum::Json<Order>) -> Res {
    sqlx::query("UPDATE categories c SET sort_order = o.n::int * 10 FROM unnest($1::bigint[]) WITH ORDINALITY AS o(id, n) WHERE c.id = o.id")
        .bind(&o.ids)
        .execute(&st.db)
        .await?;
    // No message: the rows already show the new order.
    Ok(ctx.redirect_notice("/settings/categories", ""))
}

#[derive(Deserialize)]
pub struct ArchiveForm {
    archived: Option<String>,
}

/// Archiving hides a category from the picker and stops its rules; past transactions keep it.
pub async fn archive_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<ArchiveForm>) -> Res {
    let archived = f.archived.as_deref() == Some("1");
    let to = "/settings/categories";
    let mut tx = st.db.begin().await?;
    let c = Category::find(&mut tx, id).await?.or_404()?;
    if c.key.as_deref() == Some("transfer") {
        return Ok(ctx.redirect_alert(to, "Transfers are built in and detected automatically, so they can't be archived"));
    }
    sqlx::query("UPDATE categories SET archived = $2 WHERE id = $1").bind(id).bind(archived).execute(&mut *tx).await?;
    classifier::classify_range(&mut tx, None, None).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice(to, &format!("{} {}", if archived { "Archived" } else { "Restored" }, c.name)))
}

/// Deletes an archived category for good. Its transactions become uncategorized (and are
/// re-filed by your rules and the built-in matching); its rules, budgets and limits go with it.
pub async fn delete_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let to = "/settings/categories";
    let mut tx = st.db.begin().await?;
    let c = Category::find(&mut tx, id).await?.or_404()?;
    if c.key.as_deref() == Some("transfer") {
        return Ok(ctx.redirect_alert(to, "Transfers are built in and detected automatically, so they can't be deleted"));
    }
    if !c.archived {
        return Ok(ctx.redirect_alert(to, &format!("Archive {} before deleting it", c.name)));
    }
    let splits: i64 = sqlx::query_scalar("SELECT count(DISTINCT transaction_id) FROM transaction_splits WHERE category_id = $1").bind(id).fetch_one(&mut *tx).await?;
    if splits > 0 {
        return Ok(ctx.redirect_alert(
            to,
            &format!("{} is used in {} split transaction{}. Change those splits first", c.name, splits, if splits == 1 { "" } else { "s" }),
        ));
    }
    let moved = sqlx::query("UPDATE transactions SET category_id = NULL, category_locked = false WHERE category_id = $1").bind(id).execute(&mut *tx).await?.rows_affected();
    sqlx::query("UPDATE transactions SET also_category_ids = array_remove(also_category_ids, $1) WHERE $1 = ANY(also_category_ids)").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE category_rules SET also_category_ids = array_remove(also_category_ids, $1) WHERE $1 = ANY(also_category_ids)").bind(id).execute(&mut *tx).await?;
    let payers: Vec<String> = sqlx::query_scalar("SELECT name FROM income_sources WHERE category_id = $1 AND status = 'confirmed' ORDER BY name").bind(id).fetch_all(&mut *tx).await?;
    sqlx::query("DELETE FROM categories WHERE id = $1").bind(id).execute(&mut *tx).await?;
    classifier::classify_range(&mut tx, None, None).await?;
    tx.commit().await?;
    let note = if moved == 0 { String::new() } else { format!(". Its {} transaction{} were re-filed", moved, if moved == 1 { "" } else { "s" }) };
    // Payers that filed into it stay on the Income page, but need a category again.
    let payers = if payers.is_empty() { String::new() } else { format!(". Pick a new category for {} on the Income page", payers.join(", ")) };
    Ok(ctx.redirect_notice(to, &format!("Deleted {}{note}{payers}", c.name)))
}
