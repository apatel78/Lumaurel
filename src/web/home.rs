//! "Sync now".

use axum::extract::State;
use axum::response::IntoResponse;

use super::core::*;
use crate::state::AppState;
use crate::sync::policy::Trigger;
use crate::sync::runner::Runner;
use crate::sync::runner::RunResult;
use crate::util::{pluralize, sentences};

/// "Synced Plaid (Chase) and SimpleFIN"-style lists.
fn names(r: &RunResult, statuses: &[&str]) -> String {
    let mut list: Vec<&str> = vec![];
    for s in r.sources.iter().filter(|s| statuses.contains(&s.status)) {
        if !list.contains(&s.name.as_str()) {
            list.push(&s.name);
        }
    }
    match list.as_slice() {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What "Sync now" says: how many new transactions, and which sources failed or were held back.
pub fn sync_message(r: &RunResult) -> String {
    let found = if r.txns_added == 0 { "No new transactions".to_string() } else { format!("Synced. {}", pluralize(r.txns_added, "new transaction")) };
    let note = r.note.clone().unwrap_or_default();
    match r.status.as_str() {
        "ok" => sentences(&[found, note]),
        "partial" => {
            let mut parts = vec![format!("Synced {}", names(r, &["ok"])), found.trim_start_matches("Synced. ").to_string()];
            let failed = names(r, &["error"]);
            if !failed.is_empty() {
                parts.push(format!("{failed} didn't sync: {}", r.errors.join("; ")));
            }
            let held = names(r, &["out_of_requests", "slowed_down"]);
            if !held.is_empty() {
                parts.push(format!("{held} wasn't synced"));
            }
            parts.push(note);
            sentences(&parts)
        }
        "skipped" => r.note.clone().unwrap_or_else(|| "Nothing to sync".into()),
        _ => {
            let failed = names(r, &["error"]);
            let why = if r.errors.is_empty() { "Sync failed".to_string() } else { r.errors.join("; ") };
            sentences(&[if failed.is_empty() { why } else { format!("{failed} didn't sync: {why}") }, note])
        }
    }
}

/// "Sync now" from the app: every connection, each under its own source's limits (SimpleFIN waits
/// 15 minutes between fetches, Plaid 2); the daily sync is src/lambda.rs. Runs in its own task,
/// so leaving the page mid-sync doesn't cut it off.
pub async fn sync_now(State(st): State<AppState>, ctx: Ctx) -> Res {
    let result = Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone()).run_detached(Trigger::Manual, None).await?;
    let message = sync_message(&result);
    if ctx.wants_json {
        // The React app asks for JSON and shows the message itself.
        return Ok(axum::Json(serde_json::json!({ "status": result.status, "message": message })).into_response());
    }
    let back = ctx.back_or("/");
    Ok(if result.status == "ok" || result.status == "skipped" { ctx.redirect_notice(&back, &message) } else { ctx.redirect_alert(&back, &message) }
        .into_response())
}

