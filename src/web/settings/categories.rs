//! Category form endpoints the React app posts to.

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::{Form, Json};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::web::core::*;
use crate::categorize::classifier;
use crate::ledger::edits;
use crate::models::Category;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct CategoryForm {
    name: Option<String>,
    kind: Option<String>,
    color: Option<String>,
    /// An emoji or short symbol shown in place of the color dot. Empty clears it.
    icon: Option<String>,
    /// The categories to put it under, "3,12". Empty takes it out of them all; left out, they stay as they are.
    parents: Option<String>,
    /// The categories to have under it, the same way.
    children: Option<String>,
}

fn ids_in(raw: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = raw.split(',').filter_map(|p| p.trim().parse().ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Saves what the form says about both. One that stops being a parent does so before it goes under another.
async fn set_family(tx: &mut sqlx::PgConnection, id: i64, f: &CategoryForm) -> Result<Option<String>, AppError> {
    let emptied = f.children.as_deref().is_some_and(|c| ids_in(c).is_empty());
    if emptied {
        sqlx::query("DELETE FROM category_parents WHERE parent_id = $1").bind(id).execute(&mut *tx).await?;
    }
    if let Some(raw) = &f.parents
        && let Some(p) = set_parents(tx, id, raw).await?
    {
        return Ok(Some(p));
    }
    match &f.children {
        Some(raw) if !emptied => set_children(tx, id, raw).await,
        _ => Ok(None),
    }
}

/// Puts these categories, and no others, under this one. The same rules as set_parents, from the other side.
async fn set_children(tx: &mut sqlx::PgConnection, id: i64, raw: &str) -> Result<Option<String>, AppError> {
    let ids = ids_in(raw);
    sqlx::query("LOCK TABLE category_parents IN SHARE ROW EXCLUSIVE MODE").execute(&mut *tx).await?;
    let all = Category::all(&mut *tx).await?;
    let c = all.iter().find(|c| c.id == id).or_404()?;
    if !c.parent_ids.is_empty() {
        return Ok(Some(format!("{} is a subcategory, so nothing can go under it", c.name)));
    }
    for child in &ids {
        let Some(child) = all.iter().find(|x| x.id == *child && x.id != id && x.kind == c.kind && x.kind != "transfer") else {
            return Ok(Some("Pick subcategories of the same kind".into()));
        };
        if all.iter().any(|x| x.parent_ids.contains(&child.id)) {
            return Ok(Some(format!("{} has subcategories, so it can't be a subcategory itself", child.name)));
        }
        if c.archived && !child.parent_ids.contains(&id) {
            return Ok(Some(format!("{} is archived. Restore it first", c.name)));
        }
    }
    sqlx::query("DELETE FROM category_parents WHERE parent_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO category_parents (category_id, parent_id) SELECT unnest($2::bigint[]), $1").bind(id).bind(&ids).execute(&mut *tx).await?;
    Ok(None)
}

/// Puts a category under others. One level only: a parent has no parent, so nothing nests deeper or goes round in circles.
async fn set_parents(tx: &mut sqlx::PgConnection, id: i64, raw: &str) -> Result<Option<String>, AppError> {
    let ids = ids_in(raw);
    // Two changes at once could each be fine and together nest two deep.
    sqlx::query("LOCK TABLE category_parents IN SHARE ROW EXCLUSIVE MODE").execute(&mut *tx).await?;
    let all = Category::all(&mut *tx).await?;
    let c = all.iter().find(|c| c.id == id).or_404()?;
    if !ids.is_empty() && all.iter().any(|x| x.parent_ids.contains(&id)) {
        return Ok(Some(format!("{} has subcategories, so it can't be a subcategory itself", c.name)));
    }
    for p in &ids {
        let Some(p) = all.iter().find(|x| x.id == *p && x.id != id && x.kind == c.kind && x.kind != "transfer") else {
            return Ok(Some("Pick a parent of the same kind".into()));
        };
        if !p.parent_ids.is_empty() {
            return Ok(Some(format!("{} is a subcategory, so nothing can go under it", p.name)));
        }
        if p.archived && !c.parent_ids.contains(&p.id) {
            return Ok(Some(format!("{} is archived. Restore it first", p.name)));
        }
    }
    sqlx::query("DELETE FROM category_parents WHERE category_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO category_parents (category_id, parent_id) SELECT $1, unnest($2::bigint[])").bind(id).bind(&ids).execute(&mut *tx).await?;
    Ok(None)
}

/// The icon to save: None for blank, an error for anything that isn't a short symbol.
fn category_icon(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let icon = raw.unwrap_or_default().trim();
    if icon.is_empty() {
        Ok(None)
    } else if icon.chars().count() > 12 || icon.chars().any(char::is_whitespace) || symbols(icon) > 1 {
        Err("An icon is a single emoji or symbol")
    } else {
        Ok(Some(icon.to_string()))
    }
}

/// How many symbols it shows as: 👩‍🍳, 🇫🇷 and 1️⃣ are several characters but one symbol.
fn symbols(s: &str) -> usize {
    let (mut n, mut joined, mut half_flag) = (0, false, false);
    for c in s.chars() {
        let flag = matches!(c, '\u{1F1E6}'..='\u{1F1FF}');
        match c {
            '\u{200D}' => {
                joined = true;
                continue;
            }
            // Styles, skin tones, keycaps, accents and the letters inside a region's flag.
            '\u{FE00}'..='\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{20E3}' | '\u{0300}'..='\u{036F}' | '\u{E0020}'..='\u{E007F}' => {}
            _ if joined || (flag && half_flag) => {}
            _ => n += 1,
        }
        half_flag = flag && !half_flag;
        joined = false;
    }
    n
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
    let name = crate::util::typed_name(f.name.as_deref().unwrap_or_default()).to_string();
    let color = f.color.as_deref().unwrap_or_default().to_lowercase();
    let kind = f.kind.clone().unwrap_or_default();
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
    let mut tx = st.db.begin().await?;
    if name_taken(&mut tx, &name, None).await? {
        return Ok(ctx.redirect_alert(to, &format!("“{name}” already exists")));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO categories (name, kind, color, icon, sort_order)
         VALUES ($1, $2, $3, $4, (SELECT coalesce(max(sort_order), 0) + 10 FROM categories)) RETURNING id",
    )
        .bind(&name)
        .bind(&kind)
        .bind(&color)
        .bind(&icon)
        .fetch_one(&mut *tx)
        .await?;
    if let Some(p) = set_family(&mut tx, id, &f).await? {
        return Ok(ctx.redirect_alert(to, &p));
    }
    tx.commit().await?;
    if ctx.wants_json {
        // The id: a category menu picks the one it just made.
        return Ok(Json(json!({ "ok": true, "message": format!("Added {name}"), "id": id })).into_response());
    }
    Ok(ctx.redirect_notice(to, &format!("Added {name}")))
}

pub async fn update_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<CategoryForm>) -> Res {
    let name = crate::util::typed_name(f.name.as_deref().unwrap_or_default()).to_string();
    let color = f.color.as_deref().unwrap_or_default().to_lowercase();
    let to = "/settings/categories";
    if let Some(p) = category_problem(&name, &color) {
        return Ok(ctx.redirect_alert(to, &p));
    }
    let icon = match category_icon(f.icon.as_deref()) {
        Ok(i) => i,
        Err(e) => return Ok(ctx.redirect_alert(to, e)),
    };
    let mut tx = st.db.begin().await?;
    let c = Category::find(&mut tx, id).await?.or_404()?;
    if name_taken(&mut tx, &name, Some(id)).await? {
        return Ok(ctx.redirect_alert(to, &format!("“{name}” already exists")));
    }
    // No icon field at all (an older form) leaves the icon as it was.
    let icon = if f.icon.is_some() { icon } else { c.icon };
    sqlx::query("UPDATE categories SET name = $2, color = $3, icon = $4 WHERE id = $1")
        .bind(id)
        .bind(&name)
        .bind(&color)
        .bind(&icon)
        .execute(&mut *tx)
        .await?;
    if let Some(p) = set_family(&mut tx, id, &f).await? {
        return Ok(ctx.redirect_alert(to, &p));
    }
    tx.commit().await?;
    Ok(ctx.redirect_notice(to, "Saved"))
}

#[derive(Deserialize)]
pub struct Order {
    ids: Vec<i64>,
}

/// Saves the order you dragged one kind's categories into; pickers and lists follow it.
pub async fn arrange_categories(State(st): State<AppState>, ctx: Ctx, axum::Json(o): axum::Json<Order>) -> Res {
    let mut tx = st.db.begin().await?;
    // Always locked in the same order, so two saves at once take turns.
    sqlx::query("SELECT 1 FROM categories WHERE id = ANY($1) ORDER BY id FOR UPDATE").bind(&o.ids).execute(&mut *tx).await?;
    sqlx::query("UPDATE categories c SET sort_order = o.n::int * 10 FROM unnest($1::bigint[]) WITH ORDINALITY AS o(id, n) WHERE c.id = o.id")
        .bind(&o.ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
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
/// Categories under it stay, just no longer under it.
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
    let moved: Vec<Uuid> = sqlx::query_scalar("UPDATE transactions SET category_id = NULL, category_locked = false WHERE category_id = $1 RETURNING id").bind(id).fetch_all(&mut *tx).await?;
    sqlx::query("UPDATE transactions SET also_category_ids = array_remove(also_category_ids, $1) WHERE $1 = ANY(also_category_ids)").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE category_rules SET also_category_ids = array_remove(also_category_ids, $1) WHERE $1 = ANY(also_category_ids)").bind(id).execute(&mut *tx).await?;
    let payers: Vec<String> = sqlx::query_scalar("SELECT name FROM income_sources WHERE category_id = $1 AND status = 'confirmed' ORDER BY name").bind(id).fetch_all(&mut *tx).await?;
    sqlx::query("DELETE FROM categories WHERE id = $1").bind(id).execute(&mut *tx).await?;
    classifier::classify_range(&mut tx, None, None).await?;
    let note = if moved.is_empty() { String::new() } else { format!(". {}", edits::where_to(&mut tx, &moved).await?) };
    tx.commit().await?;
    // Payers that filed into it stay on the Income page, but need a category again.
    let payers = if payers.is_empty() { String::new() } else { format!(". Pick a new category for {} on the Income page", payers.join(", ")) };
    Ok(ctx.redirect_notice(to, &format!("Deleted {}{note}{payers}", c.name)))
}
