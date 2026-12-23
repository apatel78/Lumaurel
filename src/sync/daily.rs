//! The daily sync for a copy that runs on your own computer (DAILY_SYNC=1, set in docker-compose.yml).
//! On AWS, EventBridge Scheduler does this instead (src/lambda.rs).

use std::time::Duration;

use sqlx::PgPool;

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

/// Looks every ten minutes, so a computer that was asleep catches up soon after waking.
pub fn start(st: AppState) {
    tokio::spawn(async move {
        loop {
            match due(&st.db).await {
                Ok(true) => {
                    if let Err(e) = Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone()).run_detached(Trigger::Cron, None).await {
                        tracing::error!("Daily sync failed: {e}");
                    }
                }
                Ok(false) => {}
                Err(e) => tracing::warn!("Couldn't check whether the daily sync is due: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}
