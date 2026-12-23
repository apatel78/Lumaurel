//! Settings → Security: passkeys, sessions, enrollment links and recovery codes.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::Form;
use chrono::Utc;
use serde::Deserialize;
use uuid::Uuid;

use crate::web::auth::{clear_codes_cookie, codes_cookie, take_codes, SavedQuery};
use crate::web::core::*;
use crate::auth::{owner, passkeys, policy, sessions};
use crate::state::AppState;
use crate::ui;

pub struct PasskeyView {
    pub id: Uuid,
    pub label: String,
    pub sub: String,
}

pub struct SessionView {
    pub id: String,
    pub description: String,
    pub sub: String,
    pub current: bool,
}

#[derive(Template)]
#[template(path = "security.html")]
struct SecurityPage {
    l: Layout,
    new_codes: Option<Vec<String>>,
    passkeys: Vec<PasskeyView>,
    sessions: Vec<SessionView>,
    codes_left: i64,
}

pub async fn security(State(st): State<AppState>, ctx: Ctx, Query(q): Query<SavedQuery>, headers: HeaderMap) -> Res {
    if q.saved.is_some() {
        let mut r = redirect("/settings/security");
        add_cookie(&mut r, &clear_codes_cookie(ctx.secure));
        return Ok(r);
    }
    let mut conn = st.db.acquire().await?;
    let pks = passkeys::all(&mut conn).await?;
    let current_id = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    let sess = sessions::all(&mut conn).await?;
    let new_codes = take_codes(&st, &headers);
    let page = SecurityPage {
        l: ctx.layout("Security"),
        passkeys: pks
            .iter()
            .map(|p| PasskeyView {
                id: p.id,
                label: p.device_label.clone(),
                sub: format!(
                    "Added {} · {}{}",
                    ui::within(ui::short_date(st.cfg.local_date(p.created_at), ctx.today)),
                    p.last_used_at.map_or("Not used yet".to_string(), |at| format!("Used {}", ui::within(ui::time_label(Some(at), ctx.tz)))),
                    if p.backed_up { " · Synced" } else { "" }
                ),
            })
            .collect(),
        sessions: sess
            .iter()
            .map(|s| SessionView {
                id: s.id.clone(),
                description: policy::describe_user_agent(s.user_agent.as_deref()),
                sub: format!(
                    "{}Signed in {} · Active {}{}",
                    s.passkey_id.and_then(|id| pks.iter().find(|p| p.id == id)).map(|p| format!("Passkey: {} · ", p.device_label)).unwrap_or_default(),
                    ui::within(ui::short_date(st.cfg.local_date(s.created_at), ctx.today)),
                    ui::within(ui::time_label(Some(s.last_seen_at), ctx.tz)),
                    if s.trusted { " · Kept signed in" } else { "" }
                ),
                current: s.id == current_id,
            })
            .collect(),
        codes_left: owner::recovery_codes_remaining(&mut conn).await?,
        new_codes,
    };
    render(page)
}

#[derive(Deserialize)]
pub struct LabelForm {
    device_label: Option<String>,
}

pub async fn rename_passkey(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<LabelForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    let label = f.device_label.unwrap_or_default();
    let ok = passkeys::rename(&mut conn, id, if label.trim().is_empty() { "Passkey" } else { &label }).await?;
    Ok(if ok { ctx.redirect_notice("/settings/security", "Renamed") } else { ctx.redirect_alert("/settings/security", "That passkey no longer exists") })
}

pub async fn remove_passkey(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    let current = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    Ok(match passkeys::remove(&mut conn, id, &current).await? {
        passkeys::Removed::Yes(0) => ctx.redirect_notice("/settings/security", "Passkey removed"),
        passkeys::Removed::Yes(_) => ctx.redirect_notice("/settings/security", "Passkey removed, and what it had signed in is signed out"),
        passkeys::Removed::Last => ctx.redirect_alert("/settings/security", "You can't remove your last passkey"),
        passkeys::Removed::Missing => ctx.redirect_alert("/settings/security", "That passkey no longer exists"),
    })
}

pub async fn revoke_session(State(st): State<AppState>, ctx: Ctx, Path(id): Path<String>) -> Res {
    let current = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    let mut conn = st.db.acquire().await?;
    sqlx::query("DELETE FROM owner_sessions WHERE id = $1 AND id <> $2").bind(&id).bind(&current).execute(&mut *conn).await?;
    crate::auth::enroll::cancel(&mut conn).await?;
    Ok(ctx.redirect_notice("/settings/security", "Signed out that device"))
}

pub async fn revoke_other_sessions(State(st): State<AppState>, ctx: Ctx) -> Res {
    let current = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    let mut conn = st.db.acquire().await?;
    sqlx::query("DELETE FROM owner_sessions WHERE id <> $1").bind(&current).execute(&mut *conn).await?;
    crate::auth::enroll::cancel(&mut conn).await?;
    Ok(ctx.redirect_notice("/settings/security", "Signed out every other device"))
}

#[derive(Template)]
#[template(path = "enroll_link.html")]
struct EnrollLinkPage {
    l: Layout,
    url: String,
    qr: String,
    expires: String,
}

/// A one-time link (and QR code) for registering a passkey on another device.
pub async fn enroll_link(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let (token, expires) = crate::auth::enroll::create(&mut conn, &st.keys.enroll, Utc::now()).await?;
    let url = format!("{}/enroll?token={token}", st.cfg.app_url);
    let mut r = render(EnrollLinkPage {
        l: ctx.layout("Add another device"),
        qr: crate::auth::enroll::qr_svg(&url),
        expires: ui::within(ui::time_label(Some(expires), ctx.tz)),
        url,
    })?;
    // The page holds a live sign-in link: never cache it.
    r.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(r)
}

pub async fn regenerate_codes(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut tx = st.db.begin().await?;
    let codes = owner::replace_recovery_codes(&mut tx, &st.keys.recovery).await?;
    tx.commit().await?;
    let mut r = redirect("/settings/security");
    add_cookie(&mut r, &codes_cookie(&st, &codes, ctx.secure));
    Ok(r)
}
