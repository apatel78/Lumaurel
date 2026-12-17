//! Failed attempts per IP and kind, in the database so every instance shares them.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;

use super::policy;

pub const BLOCKED_MESSAGE: &str = "Too many failed attempts. Try again later.";

pub async fn blocked(db: &mut PgConnection, ip: &str, kind: &str) -> sqlx::Result<bool> {
    let now = Utc::now();
    let failures: Vec<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT attempted_at FROM auth_attempts WHERE ip = $1 AND kind = $2 AND NOT success AND attempted_at >= $3",
    )
    .bind(ip)
    .bind(kind)
    .bind(now - policy::lookback())
    .fetch_all(db)
    .await?;
    Ok(policy::blocked_until(&failures, now).is_some())
}

pub async fn record(db: &mut PgConnection, ip: &str, kind: &str, success: bool) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO auth_attempts (ip, kind, success) VALUES ($1, $2, $3)").bind(ip).bind(kind).bind(success).execute(&mut *db).await?;
    if super::tokens::random_bytes(1)[0] < 13 {
        sqlx::query("DELETE FROM auth_attempts WHERE attempted_at < now() - interval '30 days'").execute(&mut *db).await?;
    }
    Ok(())
}
