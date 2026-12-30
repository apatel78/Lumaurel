//! Tokens for a personal assistant (an HTTP client with no browser and no passkey). What one can reach is in
//! src/web/agent.rs. The database stores only an HMAC, so a leaked copy can't be used to sign in.

use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::tokens;

pub const PREFIX: &str = "lum_";
pub const MAX_ACTIVE: i64 = 5;
pub const MAX_NAME: usize = 60;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AgentToken {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

fn hash_for(key: &[u8], token: &str) -> String {
    tokens::hmac_hex(key, &format!("agent:{token}"))
}

/// A new token, shown once and never stored; or what's wrong with the request.
pub async fn create(db: &mut PgConnection, key: &[u8], name: &str) -> sqlx::Result<Result<String, &'static str>> {
    let name = crate::util::typed_name(name).split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Ok(Err("Name the token first"));
    }
    if name.chars().count() > MAX_NAME {
        return Ok(Err("Names are 60 characters at most"));
    }
    let mut tx = db.begin().await?;
    // Two at the same moment could each be the fifth.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('lumaurel:agent_tokens'))").execute(&mut *tx).await?;
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_tokens WHERE revoked_at IS NULL").fetch_one(&mut *tx).await?;
    if active >= MAX_ACTIVE {
        return Ok(Err("You can have 5 tokens at most. Revoke one first"));
    }
    let token = format!("{PREFIX}{}", tokens::random(32));
    sqlx::query("INSERT INTO agent_tokens (name, token_hash) VALUES ($1, $2)").bind(&name).bind(hash_for(key, &token)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Ok(token))
}

/// Whether this token works right now. Notes that it was used.
pub async fn accept(db: &mut PgConnection, key: &[u8], token: &str) -> sqlx::Result<bool> {
    if !token.starts_with(PREFIX) || token.len() > 100 {
        return Ok(false);
    }
    let r = sqlx::query("UPDATE agent_tokens SET last_used_at = now() WHERE token_hash = $1 AND revoked_at IS NULL").bind(hash_for(key, token)).execute(db).await?;
    Ok(r.rows_affected() == 1)
}

pub async fn active(db: &mut PgConnection) -> sqlx::Result<Vec<AgentToken>> {
    sqlx::query_as("SELECT id, name, created_at, last_used_at FROM agent_tokens WHERE revoked_at IS NULL ORDER BY created_at, id").fetch_all(db).await
}

/// False if it's already revoked or never was.
pub async fn revoke(db: &mut PgConnection, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query("UPDATE agent_tokens SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL").bind(id).execute(db).await?;
    Ok(r.rows_affected() == 1)
}
