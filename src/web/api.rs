//! Machine endpoints. They accept a bearer secret (for curl or
//! another scheduler) or, from the app itself, your signed-in session.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde_json::json;

use super::core::*;
use crate::auth::{rate_limit, tokens};
use crate::state::AppState;
use crate::sync::policy::Trigger;
use crate::sync::runner::Runner;

pub const SECRET_HEADER: &str = "x-sync-secret";

pub enum Caller {
    Machine,
    Browser,
}

/// Ok(Machine) for a valid bearer secret, Ok(Browser) for your signed-in session
/// from this app's own pages, Err(response) otherwise.
async fn authorize(st: &AppState, ctx: &Ctx, headers: &HeaderMap, secret: Option<&str>, kind: &str) -> Res<Result<Caller, Response>> {
    // "Authorization: Bearer <secret>", or "X-Sync-Secret: <secret>" for
    // schedulers that can't send an Authorization header.
    let bearer = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|a| a.strip_prefix("Bearer ")).map(str::to_string).filter(|s| !s.trim().is_empty());
    let custom = headers.get(SECRET_HEADER).and_then(|v| v.to_str().ok()).map(str::to_string);
    if let Some(presented) = bearer.or(custom) {
        let mut conn = st.db.acquire().await?;
        if rate_limit::blocked(&mut conn, &ctx.ip, kind).await? {
            return Ok(Err(json_error(StatusCode::TOO_MANY_REQUESTS, rate_limit::BLOCKED_MESSAGE)));
        }
        let presented = presented.trim();
        let ok = matches!(secret, Some(s) if !presented.is_empty() && tokens::safe_equal(presented, s));
        if !ok {
            rate_limit::record(&mut conn, &ctx.ip, kind, false).await?;
            return Ok(Err(json_error(StatusCode::UNAUTHORIZED, "Unauthorized")));
        }
        return Ok(Ok(Caller::Machine));
    }
    if !ctx.signed_in() {
        return Ok(Err(json_error(StatusCode::UNAUTHORIZED, "Unauthorized")));
    }
    // Without a bearer secret this is a browser: same-origin only.
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) != Some(st.cfg.origin()) {
        return Ok(Err(json_error(StatusCode::FORBIDDEN, "Cross-site request blocked")));
    }
    // This route is outside the demo switch (src/demo.rs), so it must not reach real banks from a demo screen.
    let demo = axum_extra::extract::cookie::CookieJar::from_headers(headers).get(DEMO_COOKIE).is_some_and(|c| c.value() == "1");
    if demo || ctx.session.as_ref().is_some_and(|s| s.demo_locked) {
        return Ok(Err(json_error(StatusCode::FORBIDDEN, "Turn off demo mode to sync")));
    }
    Ok(Ok(Caller::Browser))
}

pub async fn health(State(st): State<AppState>) -> Response {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&st.db).await.is_ok();
    let status = if db_ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (
        status,
        Json(json!({ "status": if db_ok { "ok" } else { "degraded" }, "database": if db_ok { "ok" } else { "error" }, "time": Utc::now().to_rfc3339() })),
    )
        .into_response()
}

/// POST /api/sync. Scheduled: Bearer SYNC_SECRET, runs as "cron". From the app: runs as "manual".
pub async fn sync(State(st): State<AppState>, ctx: Ctx, headers: HeaderMap) -> Res {
    let caller = match authorize(&st, &ctx, &headers, st.cfg.sync_secret.as_deref(), "sync").await? {
        Ok(c) => c,
        Err(r) => return Ok(r),
    };
    let trigger = match caller {
        Caller::Machine => Trigger::Cron,
        Caller::Browser => Trigger::Manual,
    };
    // In its own task, so a caller that hangs up mid-sync doesn't cut it off.
    let result = Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone()).run_detached(trigger, None).await?;
    let status = if result.status == "error" { StatusCode::BAD_GATEWAY } else { StatusCode::OK };
    Ok((status, Json(result)).into_response())
}

