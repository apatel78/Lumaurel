//! Changing a transaction's category (one, several, or split across categories),
//! its note, and undoing a change. The React app (web/) posts here and gets JSON back.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{Duration, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use uuid::Uuid;

use super::core::*;
use crate::ledger::edits::{self, EditError, EditResult, Snap, SplitLine};
use crate::models::TxnRow;
use crate::state::AppState;
use crate::util::pluralize;
use crate::money;

// ---- Undo tokens: signed, expire after an hour ---------------------------------

#[derive(Serialize, Deserialize)]
struct UndoPayload {
    exp: i64,
    snaps: Vec<Snap>,
}

fn sign(key: &[u8], data: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    mac.update(data.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

pub fn undo_token(key: &[u8], snaps: &[Snap]) -> String {
    let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&UndoPayload { exp: (Utc::now() + Duration::hours(1)).timestamp(), snaps: snaps.to_vec() }).unwrap());
    let sig = sign(key, &body);
    format!("{body}.{sig}")
}

pub fn verify_undo(key: &[u8], token: &str) -> Option<Vec<Snap>> {
    let (body, sig) = token.split_once('.')?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    mac.update(body.as_bytes());
    mac.verify_slice(&URL_SAFE_NO_PAD.decode(sig).ok()?).ok()?;
    let p: UndoPayload = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()?;
    (p.exp >= Utc::now().timestamp()).then_some(p.snaps)
}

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

/// JSON for the React app (with an undo token when there is something to undo); a redirect otherwise.
fn change_reply(st: &AppState, ctx: &Ctx, result: Option<&EditResult>, message: &str) -> Res {
    if !ctx.wants_json {
        return Ok(ctx.redirect_notice(&ctx.back_or("/transactions"), message));
    }
    let undo = result.filter(|r| !r.undo.is_empty()).map(|r| undo_token(&st.keys.undo, &r.undo));
    Ok(Json(json!({ "ok": true, "message": message, "undo": undo })).into_response())
}

fn error_reply(ctx: &Ctx, message: &str) -> Response {
    if ctx.wants_json {
        return json_error(StatusCode::UNPROCESSABLE_ENTITY, message);
    }
    ctx.redirect_alert(&ctx.back_or("/transactions"), message)
}

fn edit_failed(ctx: &Ctx, e: EditError) -> Res {
    match e {
        EditError::Invalid(m) => Ok(error_reply(ctx, &m)),
        EditError::Db(e) => Err(e.into()),
    }
}

fn saved_message(r: &EditResult) -> &'static str {
    if r.rule_created { "Saved. Future transactions from this payee will use it too." } else { "Saved." }
}

pub async fn set_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(pairs): Form<Vec<(String, String)>>) -> Res {
    let Some(cat) = first_value(&pairs, "category_id").and_then(|c| c.parse::<i64>().ok()) else { return Ok(error_reply(&ctx, "Pick a category")) };
    let always = first_value(&pairs, "always").as_deref() == Some("1");
    let mut tx = st.db.begin().await?;
    match edits::set_category(&mut tx, &[id], cat, always).await {
        Ok(r) => {
            tx.commit().await?;
            change_reply(&st, &ctx, Some(&r), saved_message(&r))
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
    let mut tx = st.db.begin().await?;
    let result = if choice == "clear" {
        edits::clear_category(&mut tx, &ids).await
    } else {
        match choice.parse::<i64>() {
            Ok(cat) => edits::set_category(&mut tx, &ids, cat, false).await,
            Err(_) => return Ok(error_reply(&ctx, "Pick a category")),
        }
    };
    match result {
        Ok(r) => {
            tx.commit().await?;
            change_reply(&st, &ctx, Some(&r), &format!("Updated {}.", pluralize(ids.len() as i64, "transaction")))
        }
        Err(e) => edit_failed(&ctx, e),
    }
}

/// Let rules decide again (also removes a split).
pub async fn clear_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut tx = st.db.begin().await?;
    match edits::clear_category(&mut tx, &[id]).await {
        Ok(r) => {
            tx.commit().await?;
            change_reply(&st, &ctx, Some(&r), "Category reset; rules decide again.")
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
        Ok(r) => {
            tx.commit().await?;
            change_reply(&st, &ctx, Some(&r), &format!("Split into {n} categories."))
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
        Ok(()) => change_reply(&st, &ctx, None, "Note saved."),
        Err(e) => edit_failed(&ctx, e),
    }
}

#[derive(Deserialize)]
pub struct UndoForm {
    token: Option<String>,
}

pub async fn undo(State(st): State<AppState>, ctx: Ctx, Form(f): Form<UndoForm>) -> Res {
    let Some(snaps) = verify_undo(&st.keys.undo, f.token.as_deref().unwrap_or("")) else { return Ok(error_reply(&ctx, "That undo has expired.")) };
    let mut tx = st.db.begin().await?;
    edits::restore(&mut tx, &snaps).await?;
    tx.commit().await?;
    change_reply(&st, &ctx, None, "Undone.")
}
