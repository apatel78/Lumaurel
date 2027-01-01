//! The daily sync for a copy that runs on your own computer (DAILY_SYNC=1, set in docker-compose.yml).
//! On AWS, EventBridge Scheduler does this instead (src/lambda.rs). Both catch up later on what the daily sync couldn't reach.

use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use super::policy::Trigger;
use super::runner::Runner;
use crate::state::AppState;

/// A bank is connected and the last automatic sync was a day ago. Never for the made-up accounts from `demo-data`.
pub async fn due(db: &PgPool) -> sqlx::Result<bool> {
    let mut conn = db.acquire().await?;
    if crate::demo::is_sample(&mut conn).await? {
        return Ok(false);
    }
    // Before the first automatic one, a day after connecting: that already downloaded everything.
    sqlx::query_scalar(
        "SELECT coalesce(greatest((SELECT max(started_at) FROM sync_runs WHERE trigger = 'cron'), (SELECT min(created_at) FROM connections))
                         <= now() - interval '1 day', false) AND EXISTS (SELECT 1 FROM connections)",
    )
    .fetch_one(&mut *conn)
    .await
}

/// The connections the last daily sync didn't reach, apart from ones only you can fix (a refused login, a bill) and ones
/// that asked for a break. Also any with nothing for over a day, in case the daily sync itself never ran. Empty when everything is current. `wait_hours`: leave out any tried more recently than that.
pub async fn behind(db: &PgPool, wait_hours: i32) -> sqlx::Result<Vec<Uuid>> {
    let mut conn = db.acquire().await?;
    if crate::demo::is_sample(&mut conn).await? {
        return Ok(vec![]);
    }
    sqlx::query_scalar(
        "SELECT id FROM connections c
         -- The ten minutes: one that was already being synced when the daily sync began is current.
         WHERE coalesce(last_success_at, created_at) < greatest((SELECT max(started_at) - interval '10 minutes' FROM sync_runs WHERE trigger = 'cron'), now() - interval '26 hours')
           AND (backoff_until IS NULL OR backoff_until <= now())
           AND (last_sync_at IS NULL OR last_sync_at <= now() - make_interval(hours => $1))
           AND NOT EXISTS (SELECT 1 FROM sync_runs WHERE trigger = 'catch_up' AND started_at > now() - make_interval(hours => $1))
           AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(last_messages) m WHERE m->>'code' IN ('error.auth', 'error.payment'))
         ORDER BY created_at",
    )
    .bind(wait_hours)
    .fetch_all(&mut *conn)
    .await
}

/// At home a source that's behind is asked again this often.
const CATCH_UP_HOURS: i32 = 6;

/// One look: the daily sync if it's time, or what it missed.
pub async fn look(st: &AppState) -> sqlx::Result<()> {
    let runner = Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone());
    if due(&st.db).await? {
        runner.run_detached(Trigger::Cron, None).await?;
        return Ok(());
    }
    let late = behind(&st.db, CATCH_UP_HOURS).await?;
    if !late.is_empty() {
        // One try each time: a day without answers has to leave you some of SimpleFIN's daily requests.
        Runner { retries: 0, ..runner }.run_detached(Trigger::CatchUp, Some(late)).await?;
    }
    Ok(())
}

/// Looks every ten minutes, so a computer that was asleep catches up soon after waking.
pub fn start(st: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = look(&st).await {
                tracing::error!("Daily sync failed: {e}");
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}
