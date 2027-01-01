//! What a personal assistant can do with its token (Settings → Security): read transactions and change how they're
//! organized. Everything not in `ROUTES` is refused, routes added later included. See docs/agent-api.md.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, MatchedPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::api_v1::{txn_json, TxnJson};
use super::core::*;
use super::settings::banks;
use crate::auth::{agent_tokens, rate_limit};
use crate::models::{last_sync_success, TxnRow};
use crate::state::AppState;

/// Every method and route (as written in `owner_routes`) a token is accepted on.
const ROUTES: [(&str, &str); 29] = [
    ("GET", "/api/v1/agent/new"),
    ("GET", "/api/v1/transactions"),
    ("GET", "/api/v1/transactions/{id}/splits"),
    ("GET", "/api/v1/categories"),
    ("GET", "/api/v1/rules"),
    ("GET", "/api/v1/trips"),
    ("GET", "/api/v1/trips/{id}"),
    ("GET", "/api/v1/review"),
    ("POST", "/transactions/{id}/category"),
    ("POST", "/transactions/{id}/also"),
    ("POST", "/transactions/{id}/splits"),
    ("POST", "/transactions/{id}/splits/remove"),
    ("POST", "/transactions/{id}/note"),
    ("POST", "/transactions/bulk_category"),
    ("POST", "/transactions/bulk_undo"),
    ("POST", "/api/v1/transactions/{id}/rename"),
    ("POST", "/settings/categories"),
    ("POST", "/settings/rules"),
    ("POST", "/settings/rules/{id}"),
    ("POST", "/settings/rules/{id}/delete"),
    ("POST", "/api/v1/rules/{id}/toggle"),
    ("POST", "/api/v1/trips"),
    ("POST", "/api/v1/trips/{id}"),
    ("POST", "/api/v1/trips/{id}/add"),
    ("POST", "/api/v1/trips/remove"),
    ("POST", "/api/v1/review/ignore"),
    ("POST", "/api/v1/review/undo"),
    ("POST", "/api/v1/review/new_ones"),
    ("POST", "/api/v1/review/restore"),
];

/// Kind of failed attempt, for the rate limit.
const ATTEMPT: &str = "agent_token";

/// On a request whose token was accepted for the route it's on: `csrf` and `require_owner` let it through.
#[derive(Clone, Copy)]
pub struct Agent;

/// The token of a "Bearer lum_..." header, working or not.
fn presented(h: &HeaderMap) -> Option<String> {
    let (scheme, token) = h.get(header::AUTHORIZATION)?.to_str().ok()?.trim().split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token.starts_with(agent_tokens::PREFIX)).then(|| token.to_string())
}

/// Judges a request carrying an agent token by that token alone, on every route of the app: some outside `require_owner`
/// look at your session cookie themselves.
pub async fn guard(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some(token) = presented(req.headers()) else { return next.run(req).await };
    // Neither your session nor demo mode has a say.
    req.headers_mut().remove(header::COOKIE);
    req.headers_mut().insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let ip = client_ip(req.headers(), peer, st.cfg.trust_proxy);
    let route = req.extensions().get::<MatchedPath>().map(MatchedPath::as_str);
    let allowed = route.is_some_and(|r| ROUTES.contains(&(req.method().as_str(), r)));
    match refusal(&st, &ip, &token, allowed).await {
        Ok(None) => {}
        Ok(Some(refused)) => return refused,
        Err(e) => return in_json(e.into_response()).await,
    }
    req.extensions_mut().insert(Agent);
    in_json(next.run(req).await).await
}

async fn refusal(st: &AppState, ip: &str, token: &str, allowed: bool) -> Res<Option<Response>> {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, ip, ATTEMPT).await? {
        return Ok(Some(json_error(StatusCode::TOO_MANY_REQUESTS, rate_limit::BLOCKED_MESSAGE)));
    }
    if !agent_tokens::accept(&mut conn, &st.keys.agent, token).await? {
        rate_limit::record(&mut conn, ip, ATTEMPT, false).await?;
        return Ok(Some(json_error(StatusCode::UNAUTHORIZED, "That token doesn't work")));
    }
    Ok((!allowed).then(|| json_error(StatusCode::FORBIDDEN, "Agent tokens can't do that")))
}

/// Errors meant for a browser (a page, or a form reader's plain text), as JSON.
async fn in_json(res: Response) -> Response {
    let status = res.status();
    let json = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json"));
    if json || !(status.is_client_error() || status.is_server_error()) {
        return res;
    }
    let message = match res.extensions().get::<ErrorMessage>() {
        Some(m) => m.0.clone(),
        None => {
            let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap_or_default();
            Some(String::from_utf8_lossy(&body).trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| status.canonical_reason().unwrap_or("Error").to_string())
        }
    };
    json_error(status, &message)
}

// ---- What's new --------------------------------------------------------------

const PAGE: usize = 100;

#[derive(Deserialize)]
pub struct NewQuery {
    since: Option<String>,
    cursor: Option<String>,
}

#[derive(Serialize)]
struct NewTxn {
    #[serde(flatten)]
    txn: TxnJson,
    first_seen_at: DateTime<Utc>,
}

/// Where a page ended. Postgres keeps microseconds.
fn cursor_for(at: DateTime<Utc>, id: Uuid) -> String {
    URL_SAFE_NO_PAD.encode(format!("{}:{id}", at.timestamp_micros()))
}

fn read_cursor(raw: &str) -> Option<(DateTime<Utc>, Uuid)> {
    let text = String::from_utf8(URL_SAFE_NO_PAD.decode(raw).ok()?).ok()?;
    let (at, id) = text.split_once(':')?;
    // Only what a time in `since` could be, so Postgres can hold it too.
    let at = DateTime::from_timestamp_micros(at.parse().ok()?).filter(|t| (0..=9999).contains(&chrono::Datelike::year(t)))?;
    Some((at, id.parse().ok()?))
}

/// GET /api/v1/agent/new?since=&cursor=: transactions first pulled into the app since then, oldest first. A pending one
/// that posts isn't new again.
pub async fn new_transactions(State(st): State<AppState>, Query(q): Query<NewQuery>) -> Res {
    let Some(since) = q.since.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|t| t.with_timezone(&Utc)) else {
        return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, "since is a time like 2026-12-31T00:00:00Z"));
    };
    let after = match q.cursor.as_deref().map(read_cursor) {
        None => None,
        Some(Some(c)) => Some(c),
        Some(None) => return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, "cursor is the next_cursor of the page before")),
    };
    let mut conn = st.db.acquire().await?;
    let as_of: DateTime<Utc> = sqlx::query_scalar("SELECT now()").fetch_one(&mut *conn).await?;
    let mut page: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        "SELECT t.id, t.first_seen_at FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE NOT a.hidden AND t.first_seen_at >= $1 AND ($2::timestamptz IS NULL OR (t.first_seen_at, t.id) > ($2, $3))
         ORDER BY t.first_seen_at, t.id LIMIT $4",
    )
    .bind(since)
    .bind(after.map(|c| c.0))
    .bind(after.map(|c| c.1))
    .bind(PAGE as i64 + 1)
    .fetch_all(&mut *conn)
    .await?;
    let more = page.len() > PAGE;
    page.truncate(PAGE);
    let next_cursor = page.last().filter(|_| more).map(|(id, at)| cursor_for(*at, *id));
    let ids: Vec<Uuid> = page.iter().map(|p| p.0).collect();
    let found = TxnRow::by_ids(&mut conn, &ids).await?;
    let links = banks::links(&mut conn).await?;
    let rows: Vec<NewTxn> =
        page.iter().filter_map(|(id, at)| found.iter().find(|t| t.id == *id).map(|t| NewTxn { txn: txn_json(t), first_seen_at: *at })).collect();
    Ok(Json(json!({
        "as_of": as_of,
        "rows": rows,
        "next_cursor": next_cursor,
        "last_sync_success": last_sync_success(&mut conn).await?,
        "needs_attention": banks::sign_in_again(&links),
        "connections": links.iter().map(|l| json!({ "name": l.name, "service": l.service(), "last_success": l.last_success })).collect::<Vec<_>>(),
    }))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_reads_back_and_junk_does_not() {
        let at = DateTime::from_timestamp_micros(1_790_000_000_123_456).unwrap();
        let id = Uuid::from_u128(7);
        assert_eq!(read_cursor(&cursor_for(at, id)), Some((at, id)));
        for bad in ["", "x", "bm9wZQ", &URL_SAFE_NO_PAD.encode(format!("{}:{id}", i64::MAX))] {
            assert_eq!(read_cursor(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_bearer_lum_header_is_an_agents() {
        let h = |v: &str| HeaderMap::from_iter([(header::AUTHORIZATION, HeaderValue::from_str(v).unwrap())]);
        assert_eq!(presented(&h("Bearer lum_abc")).as_deref(), Some("lum_abc"));
        assert_eq!(presented(&h("bearer  lum_abc ")).as_deref(), Some("lum_abc"), "however it's written, cookies are ignored");
        for other in ["Bearer abc", "Basic lum_abc", "lum_abc"] {
            assert_eq!(presented(&h(other)), None, "{other}");
        }
    }
}
