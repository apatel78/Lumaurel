//! Settings → Connections: SimpleFIN and Plaid links, syncs and backfills.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::web::core::*;
use crate::web::coverage::{self, InstitutionCoverage, Status};
use crate::models::{settings, Account};
use crate::state::AppState;
use crate::sync::policy::{backfill_key, Backfill, Trigger};
use crate::sync::{connections, runner::Runner};
use crate::util::pluralize;
use crate::ui;

pub struct ConnView {
    pub id: Uuid,
    pub label: String,
    pub plaid: bool,
    pub sub: String,
    pub messages: Vec<(bool, String)>,
    pub paused: Option<String>,
    pub history: Option<String>,
    pub history_running: bool,
    pub accounts: Vec<String>,
}

pub struct RunView {
    pub when: String,
    pub trigger: String,
    pub status: String,
    pub detail: String,
    pub added: i32,
}

#[derive(Template)]
#[template(path = "connections.html")]
struct ConnectionsPage {
    l: Layout,
    connections: Vec<ConnView>,
    has_simplefin: bool,
    plaid: bool,
    plaid_env: String,
    runs: Vec<RunView>,
    institutions: Vec<InstitutionCoverage>,
    verified: usize,
}

impl ConnectionsPage {
    fn when(&self, t: &Option<DateTime<Utc>>) -> String {
        ui::time_label(*t, self.l.tz)
    }
}

pub async fn connections_page(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let rows: Vec<(Uuid, String, String, Option<DateTime<Utc>>, Value, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT id, provider, label, last_success_at, last_messages, backoff_until FROM connections ORDER BY created_at")
            .fetch_all(&mut *conn)
            .await?;
    let accounts = Account::all(&mut conn).await?;
    let mut views = vec![];
    for (id, provider, label, last_success, messages, backoff) in rows {
        let names: Vec<String> = accounts.iter().filter(|a| a.connection_id == Some(id)).map(|a| a.name()).collect();
        let backfill: Option<Backfill> = settings::get(&mut conn, &backfill_key(id)).await?.and_then(|v| serde_json::from_value(v).ok());
        let msgs = messages
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| {
                        let code = m["code"].as_str().unwrap_or("");
                        let inst = m["institution"].as_str().map(|i| format!("{i}: ")).unwrap_or_default();
                        (code.starts_with("error"), format!("{inst}{}", m["message"].as_str().unwrap_or("")))
                    })
                    .collect()
            })
            .unwrap_or_default();
        views.push(ConnView {
            id,
            plaid: provider == "plaid",
            sub: format!("{} · last success {}", pluralize(names.len() as i64, "account"), ui::time_label(last_success, ctx.tz)),
            messages: msgs,
            paused: backoff.filter(|b| *b > Utc::now()).map(|b| ui::time_label(Some(b), ctx.tz)),
            history_running: backfill.as_ref().is_some_and(|b| b.running()),
            history: backfill.map(|b| {
                let mut s = format!(
                    "History: {} · {} · {} transactions seen",
                    if b.running() { "downloading" } else { "done" },
                    pluralize(b.windows_fetched, "90-day window"),
                    crate::util::delimit(b.txns_seen)
                );
                if b.running() {
                    s.push_str(&format!(" · back to {}", ui::short_date(st.cfg.local_date(b.next_end), ctx.today)));
                }
                s
            }),
            accounts: names,
            label,
        });
    }
    let runs: Vec<(DateTime<Utc>, String, String, Option<String>, Value, i32)> =
        sqlx::query_as("SELECT started_at, trigger, status, note, errors_list, txns_added FROM sync_runs ORDER BY started_at DESC LIMIT 10")
            .fetch_all(&mut *conn)
            .await?;
    let runs = runs
        .into_iter()
        .map(|(t, trigger, status, note, errors, added)| {
            let mut parts: Vec<String> = errors.as_array().map(|a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect()).unwrap_or_default();
            if let Some(n) = note.filter(|n| !n.is_empty()) {
                parts.push(n);
            }
            RunView { when: ui::time_label(Some(t), ctx.tz), trigger, status, detail: crate::util::sentences(&parts), added }
        })
        .collect();
    let institutions = coverage::institutions(&mut conn, ctx.today).await?;
    let verified = institutions.iter().filter(|i| i.status == Status::Verified).count();
    render(ConnectionsPage {
        l: ctx.layout("Connections"),
        institutions,
        verified,
        has_simplefin: views.iter().any(|c| !c.plaid),
        connections: views,
        plaid: st.cfg.plaid_configured(),
        plaid_env: st.cfg.plaid_env.clone(),
        runs,
    })
}

#[derive(Deserialize)]
pub struct SetupTokenForm {
    setup_token: Option<String>,
}

fn runner(st: &AppState) -> Runner {
    Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone())
}

/// Claims a SimpleFIN setup token, then downloads history.
pub async fn connect_simplefin(State(st): State<AppState>, ctx: Ctx, Form(f): Form<SetupTokenForm>) -> Res {
    let token = f.setup_token.unwrap_or_default();
    if let Err(e) = connections::connect_simplefin(&st.db, &st.cfg, st.http.as_ref(), token.trim()).await {
        return Ok(ctx.redirect_alert("/settings/connections", &e));
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let mut notice = format!("SimpleFIN connected. {} found. Check each institution below", pluralize(result.accounts_seen, "account"));
    if let Some(n) = result.note {
        notice = crate::util::sentences(&[notice, n]);
    }
    Ok(ctx.redirect_notice("/settings/connections", &notice))
}

pub async fn remove_connection(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    match connections::remove(&st.db, &st.cfg, st.http.as_ref(), id).await {
        Ok(()) => Ok(ctx.redirect_notice("/settings/connections", "Connection removed. Its accounts and history are kept")),
        Err(e) => Ok(ctx.redirect_alert("/settings/connections", &e)),
    }
}

/// Fetches older history now (uses the daily request budget).
pub async fn backfill(State(st): State<AppState>, ctx: Ctx, Path(_id): Path<Uuid>) -> Res {
    let result = runner(&st).run(Trigger::Backfill).await?;
    let mut parts = vec![if result.status == "error" { result.errors.first().cloned().unwrap_or_default() } else { "History download ran".into() }];
    if let Some(n) = result.note {
        parts.push(n);
    }
    Ok(ctx.redirect_notice("/settings/connections", &crate::util::sentences(&parts)))
}

#[derive(Deserialize, Default)]
pub struct LinkTokenBody {
    connection_id: Option<String>,
}

pub async fn plaid_link_token(State(st): State<AppState>, Json(b): Json<LinkTokenBody>) -> Res {
    let id = b.connection_id.as_deref().and_then(|c| Uuid::parse_str(c).ok());
    match connections::create_link_token(&st.db, &st.cfg, st.http.as_ref(), id).await {
        Ok(t) => Ok(Json(json!({ "linkToken": t })).into_response()),
        Err(e) => Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e)),
    }
}

#[derive(Deserialize)]
pub struct ExchangeBody {
    public_token: Option<String>,
    institution: Option<String>,
}

pub async fn plaid_exchange(State(st): State<AppState>, ctx: Ctx, Json(b): Json<ExchangeBody>) -> Res {
    let institution: String =
        b.institution.map(|i| i.trim().chars().take(80).collect::<String>()).filter(|i| !i.is_empty()).unwrap_or_else(|| "Plaid institution".into());
    if let Err(e) = connections::connect_plaid(&st.db, &st.cfg, st.http.as_ref(), b.public_token.as_deref().unwrap_or(""), &institution).await {
        return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e));
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let msg = format!("{institution} connected. {} found. Check it below", pluralize(result.accounts_seen, "account"));
    Ok(with_flash(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), &msg, ctx.secure))
}

pub async fn reconnected(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    connections::mark_reconnected(&st.db, id).await?;
    // Fetch now, so accounts just added show up right away.
    let result = runner(&st).run(Trigger::Backfill).await?;
    let msg = format!("Updated. {} found. Check them below", pluralize(result.accounts_seen, "account"));
    Ok(with_flash(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), &msg, ctx.secure))
}

#[derive(Template)]
#[template(path = "plaid_oauth.html")]
struct PlaidOauthPage {
    l: Layout,
}

/// Plaid sends you back here after signing in on a bank's own site.
pub async fn plaid_oauth(ctx: Ctx) -> Res {
    render(PlaidOauthPage { l: ctx.layout("Plaid") })
}
