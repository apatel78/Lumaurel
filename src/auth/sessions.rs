//! Sessions are random 32-byte cookie tokens; the database stores only an
//! HMAC of the token, so a database leak can't be replayed as a cookie.

use chrono::{DateTime, Duration, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use super::policy::{self, SessionState};
use super::tokens;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Session {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub user_agent: Option<String>,
    pub restricted: bool,
    pub trusted: bool,
    /// Demo mode is locked on for this session until a passkey is used.
    pub demo_locked: bool,
    /// The passkey it was opened with (unknown for older sessions, and none for a recovery session).
    pub passkey_id: Option<Uuid>,
}

/// How long a restricted session lasts.
pub const RESTRICTED_MINUTES: i64 = 15;

pub fn cookie_name(secure: bool) -> &'static str {
    if secure { "__Host-lumaurel_session" } else { "lumaurel_session" }
}

pub fn id_for(key: &[u8], token: &str) -> String {
    tokens::hmac_hex(key, &format!("session:{token}"))
}

/// Starts a session and returns its cookie token. Recovery (restricted) sessions are never trusted.
pub async fn start(db: &mut PgConnection, key: &[u8], user_agent: Option<&str>, restricted: bool, trusted: bool, passkey: Option<Uuid>) -> sqlx::Result<String> {
    let trusted = trusted && !restricted;
    let token = tokens::random(32);
    let now = Utc::now();
    let ua: Option<String> = user_agent.map(|u| u.chars().take(300).collect()).filter(|u: &String| !u.is_empty());
    sqlx::query("INSERT INTO owner_sessions (id, created_at, last_seen_at, expires_at, user_agent, restricted, trusted, passkey_id) VALUES ($1, $2, $2, $3, $4, $5, $6, $7)")
        .bind(id_for(key, &token))
        .bind(now)
        // A restricted session (recovery code or one-time link) only exists to add a passkey,
        // so it lasts minutes, not weeks.
        .bind(if restricted { now + Duration::minutes(RESTRICTED_MINUTES) } else { now + Duration::days(policy::max_age_days(trusted)) })
        .bind(ua)
        .bind(restricted)
        .bind(trusted)
        .bind(passkey)
        .execute(&mut *db)
        .await?;
    // Opportunistic cleanup of dead sessions.
    sqlx::query("DELETE FROM owner_sessions WHERE expires_at < $1 OR (NOT trusted AND last_seen_at < $2) OR last_seen_at < $3")
        .bind(now)
        .bind(now - Duration::days(policy::SESSION_IDLE_DAYS))
        .bind(now - Duration::days(policy::TRUSTED_IDLE_DAYS))
        .execute(&mut *db)
        .await?;
    Ok(token)
}

/// The session for a cookie token, or None if missing, expired or idle.
pub async fn from_token(db: &mut PgConnection, key: &[u8], token: &str) -> sqlx::Result<Option<Session>> {
    if token.is_empty() || token.len() > 100 {
        return Ok(None);
    }
    let id = id_for(key, token);
    let s: Option<Session> =
        sqlx::query_as("SELECT id, created_at, last_seen_at, expires_at, user_agent, restricted, trusted, demo_locked, passkey_id FROM owner_sessions WHERE id = $1")
            .bind(&id)
            .fetch_optional(&mut *db)
            .await?;
    let Some(mut s) = s else { return Ok(None) };
    let now = Utc::now();
    if policy::session_state(s.expires_at, s.last_seen_at, s.trusted, now) != SessionState::Valid {
        sqlx::query("DELETE FROM owner_sessions WHERE id = $1").bind(&id).execute(&mut *db).await?;
        return Ok(None);
    }
    if policy::touch(s.last_seen_at, now) {
        sqlx::query("UPDATE owner_sessions SET last_seen_at = $2 WHERE id = $1").bind(&id).bind(now).execute(&mut *db).await?;
        s.last_seen_at = now;
    }
    Ok(Some(s))
}

pub async fn end_token(db: &mut PgConnection, key: &[u8], token: &str) -> sqlx::Result<()> {
    if !token.is_empty() {
        sqlx::query("DELETE FROM owner_sessions WHERE id = $1").bind(id_for(key, token)).execute(db).await?;
    }
    Ok(())
}

pub async fn all(db: &mut PgConnection) -> sqlx::Result<Vec<Session>> {
    sqlx::query_as("SELECT id, created_at, last_seen_at, expires_at, user_agent, restricted, trusted, demo_locked, passkey_id FROM owner_sessions ORDER BY last_seen_at DESC")
        .fetch_all(db)
        .await
}
