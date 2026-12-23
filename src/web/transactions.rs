//! Changing a transaction's category (one, several, or split across categories)
//! and its note. The React app (web/) posts here and gets JSON back.

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::core::*;
use crate::ledger::edits::{Reach, self, EditError, SplitLine};
use crate::models::TxnRow;
use crate::state::AppState;
use crate::util::pluralize;
use crate::money;

async fn find_row(conn: &mut sqlx::PgConnection, id: Uuid) -> Res<TxnRow> {
    TxnRow::by_ids(conn, &[id]).await?.into_iter().next().or_404()
}

/// The split lines of one transaction, for the split editor. Amounts are positive cents.
pub async fn splits(State(st): State<AppState>, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    let t = find_row(&mut conn, id).await?;
    let lines: Vec<(i64, i64, Option<String>)> =
        sqlx::query_as("SELECT category_id, amount_cents, note FROM transaction_splits WHERE transaction_id = $1 ORDER BY position")
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
    Ok(Json(json!({
        "total_cents": t.amount_cents.abs(),
        "lines": lines.into_iter().map(|(c, a, n)| json!({ "category_id": c, "amount_cents": a.abs(), "note": n })).collect::<Vec<_>>(),
    }))
    .into_response())
}

// ---- Changes ---------------------------------------------------------------------------

/// "Saved." and the like (JSON for the React app).
fn change_reply(ctx: &Ctx, message: &str) -> Res {
    Ok(ctx.redirect_notice(&ctx.back_or("/transactions"), message))
}

/// `change_reply` for a change that can be taken back: `undo_id` is what bulk_undo takes for this very one.
fn undoable_reply(ctx: &Ctx, message: &str, undo_id: Uuid) -> Res {
    if ctx.wants_json {
        return Ok(Json(json!({ "ok": true, "message": message, "undo_id": undo_id })).into_response());
    }
    change_reply(ctx, message)
}

/// Which change to take back; the last one when it isn't said.
pub(super) fn undo_id(pairs: &[(String, String)]) -> Result<Option<Uuid>, &'static str> {
    first_value(pairs, "undo_id").map(|v| v.parse().map_err(|_| "Nothing to undo")).transpose()
}

pub(super) fn error_reply(ctx: &Ctx, message: &str) -> Response {
    ctx.redirect_alert(&ctx.back_or("/transactions"), message)
}

fn edit_failed(ctx: &Ctx, e: EditError) -> Res {
    match e {
        EditError::Invalid(m) => Ok(error_reply(ctx, &m)),
        EditError::Db(e) => Err(e.into()),
    }
}

/// `others`: how many more a new rule moved.
fn saved_message(others: Option<usize>) -> String {
    match others {
        None => "Saved".into(),
        Some(0) => "Saved. New ones will use it too".into(),
        Some(n) => format!("Saved. {} changed too, and new ones will follow", pluralize(n as i64, "other transaction")),
    }
}

pub async fn set_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(pairs): Form<Vec<(String, String)>>) -> Res {
    let Some(cat) = first_value(&pairs, "category_id").and_then(|c| c.parse::<i64>().ok()) else { return Ok(error_reply(&ctx, "Pick a category")) };
    let always = first_value(&pairs, "always").as_deref() == Some("1");
    let mut tx = st.db.begin().await?;
    edits::remember(&mut tx).await?;
    edits::remember_rules(&mut tx, if always { std::slice::from_ref(&id) } else { &[] }).await?;
    match edits::set_category(&mut tx, &[id], cat, if always { Reach::Always } else { Reach::Once }).await {
        Ok(others) => {
            let undo = edits::keep_changes(&mut tx, &[id]).await?;
            let matched = if others.is_some() { edits::matched_elsewhere(&mut tx, id, cat).await? } else { 0 };
            tx.commit().await?;
            let mut said = saved_message(others);
            if matched > 0 {
                said = format!("{said}. {} matched as a transfer, so {}", if matched == 1 { "1 other is".into() } else { format!("{matched} others are") }, if matched == 1 { "it stays one" } else { "they stay that way" });
            }
            undoable_reply(&ctx, &said, undo)
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

/// POST /transactions/{id}/also: every other category it's filed under (ids; none takes them all off).
pub async fn set_also(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(pairs): Form<Vec<(String, String)>>) -> Res {
    let ids: Vec<i64> = all_values(&pairs, "ids").iter().map(|v| v.parse().unwrap_or(0)).collect();
    let mut tx = st.db.begin().await?;
    match edits::set_also(&mut tx, id, &ids).await {
        Ok(()) => {
            tx.commit().await?;
            change_reply(&ctx, "Saved")
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

pub async fn bulk_category(State(st): State<AppState>, ctx: Ctx, Form(pairs): Form<Vec<(String, String)>>) -> Res {
    let ids = match edits::distinct(&all_values(&pairs, "ids")) {
        Ok(ids) => ids,
        Err(e) => return edit_failed(&ctx, e),
    };
    let choice = first_value(&pairs, "category_id").unwrap_or_default();
    // "Also new ones": saves a rule per merchant too, without touching the ones you didn't pick.
    let always = first_value(&pairs, "always").as_deref() == Some("1") && choice != "clear";
    let mut tx = st.db.begin().await?;
    edits::remember(&mut tx).await?;
    edits::remember_rules(&mut tx, if always { &ids } else { &[] }).await?;
    let result = if choice == "clear" {
        edits::clear_category(&mut tx, &ids).await
    } else {
        match choice.parse::<i64>() {
            Ok(cat) => match edits::set_category(&mut tx, &ids, cat, Reach::Once).await {
                Ok(_) if always => edits::save_rules(&mut tx, &ids, cat).await.map(|_| ()).map_err(Into::into),
                other => other.map(|_| ()),
            },
            Err(_) => return Ok(error_reply(&ctx, "Pick a category")),
        }
    };
    match result {
        Ok(()) => {
            let undo = edits::keep_changes(&mut tx, &ids).await?;
            tx.commit().await?;
            undoable_reply(&ctx, &format!("Updated {}", pluralize(ids.len() as i64, "transaction")), undo)
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

/// POST /transactions/bulk_undo: undo_id (the last one if left out). Puts a category change (one or many) back the way it was.
pub async fn bulk_undo(State(st): State<AppState>, ctx: Ctx, Form(p): Form<Vec<(String, String)>>) -> Res {
    let change = match undo_id(&p) {
        Ok(c) => c,
        Err(e) => return Ok(error_reply(&ctx, e)),
    };
    let mut tx = st.db.begin().await?;
    match edits::undo_bulk(&mut tx, change).await {
        Ok((n, left)) => {
            tx.commit().await?;
            let kept = if left > 0 { format!(", but not the {left} you changed since") } else { String::new() };
            change_reply(&ctx, &format!("Put {} back{kept}", pluralize(n as i64, "transaction")))
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

/// Let rules decide again (also removes a split).
pub async fn clear_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    match edits::clear_category(&mut tx, &[id]).await {
        Ok(()) => {
            tx.commit().await?;
            change_reply(&ctx, "Category reset; rules decide again")
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

/// POST /transactions/{id}/splits/remove: one category again, the one it had before.
pub async fn remove_split(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    match edits::remove_split(&mut tx, id).await {
        Ok(()) => {
            tx.commit().await?;
            change_reply(&ctx, "Split removed")
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

/// Split lines arrive as lines[0][category_id], lines[0][amount], lines[0][note], ...
fn split_lines(pairs: &[(String, String)]) -> Vec<(usize, String, String, String)> {
    let mut by: std::collections::BTreeMap<usize, (String, String, String)> = Default::default();
    for (k, v) in pairs {
        let Some(rest) = k.strip_prefix("lines[") else { continue };
        let Some((idx, field)) = rest.split_once("][") else { continue };
        let Ok(i) = idx.parse::<usize>() else { continue };
        if i >= 50 {
            continue;
        }
        let e = by.entry(i).or_default();
        match field.trim_end_matches(']') {
            "category_id" => e.0 = v.clone(),
            "amount" => e.1 = v.clone(),
            "note" => e.2 = v.clone(),
            _ => {}
        }
    }
    by.into_iter().map(|(i, (c, a, n))| (i, c, a, n)).collect()
}

pub async fn save_splits(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(pairs): Form<Vec<(String, String)>>) -> Res {
    let mut conn = st.db.acquire().await?;
    let t = find_row(&mut conn, id).await?;
    drop(conn);
    let mut lines: Vec<SplitLine> = vec![];
    for (_, cat, amount, note) in split_lines(&pairs) {
        if cat.trim().is_empty() && amount.trim().is_empty() {
            continue;
        }
        let Ok(cents) = money::parse_dollars(&amount) else { return Ok(error_reply(&ctx, "Enter each amount as dollars, like 12.50")) };
        // Lines are typed as positive amounts; they take the transaction's sign.
        let cents = if t.amount_cents < 0 { -cents.abs() } else { cents.abs() };
        let note = Some(note.trim().chars().take(500).collect::<String>()).filter(|n| !n.is_empty());
        lines.push(SplitLine { category_id: cat.trim().parse().unwrap_or(0), amount_cents: cents, note });
    }
    let n = lines.len();
    let mut tx = st.db.begin().await?;
    match edits::save_splits(&mut tx, id, &lines).await {
        Ok(()) => {
            tx.commit().await?;
            change_reply(&ctx, &format!("Split into {n} categories"))
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

#[derive(Deserialize)]
pub struct NoteForm {
    note: Option<String>,
}

pub async fn note(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<NoteForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    match edits::set_note(&mut conn, id, f.note.as_deref().unwrap_or("")).await {
        Ok(()) => change_reply(&ctx, "Note saved"),
        Err(e) => edit_failed(&ctx, e),
    }
}
