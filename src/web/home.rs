//! "Sync now".

use axum::extract::State;
use axum::response::IntoResponse;

use super::core::*;
use crate::state::AppState;
use crate::sync::policy::Trigger;
use crate::sync::runner::Runner;
use crate::util::{pluralize, sentences};

/// "Sync now" from the app (15-minute cooldown; the daily sync is src/lambda.rs).
pub async fn sync_now(State(st): State<AppState>, ctx: Ctx) -> Res {
    let result = Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone()).run(Trigger::Manual).await?;
    let mut message = match result.status.as_str() {
        "ok" => format!("Synced. {}", pluralize(result.txns_added, "new transaction")),
        "partial" => format!("Some connections synced. {}", result.errors.first().cloned().unwrap_or_default()),
        "skipped" => result.note.clone().unwrap_or_else(|| "Nothing to sync".into()),
        _ => result.errors.first().cloned().unwrap_or_else(|| "Sync failed".into()),
    };
    if let Some(n) = &result.note
        && (result.status == "ok" || result.status == "partial") {
            message = sentences(&[message, n.clone()]);
        }
    if ctx.wants_json {
        // The React app asks for JSON and shows the message itself.
        return Ok(axum::Json(serde_json::json!({ "status": result.status, "message": message })).into_response());
    }
    let back = ctx.back_or("/");
    Ok(if result.status == "ok" || result.status == "skipped" { ctx.redirect_notice(&back, &message) } else { ctx.redirect_alert(&back, &message) }
        .into_response())
}

