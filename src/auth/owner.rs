//! The single owner: setup token, WebAuthn user handle, recovery codes.

use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::tokens;
use crate::config::Config;
use crate::models::settings;

pub const RECOVERY_CODE_COUNT: usize = 10;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SetupStatus {
    Open,
    Closed,
    BadToken,
}

pub fn fingerprint(token: &str) -> String {
    tokens::sha256_hex(&format!("setup:{token}"))
}

async fn used_tokens(db: &mut PgConnection) -> sqlx::Result<Vec<String>> {
    Ok(settings::get(db, "setup_tokens_used")
        .await?
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default())
}

/// Setup is open only while SETUP_TOKEN is set and has not been used.
/// Setting a new SETUP_TOKEN reopens it once (if every passkey is lost).
pub async fn setup_status(db: &mut PgConnection, cfg: &Config, provided: &str) -> sqlx::Result<SetupStatus> {
    let Some(configured) = cfg.setup_token.as_deref() else { return Ok(SetupStatus::Closed) };
    if used_tokens(db).await?.contains(&fingerprint(configured)) {
        return Ok(SetupStatus::Closed);
    }
    Ok(if tokens::safe_equal(provided, configured) { SetupStatus::Open } else { SetupStatus::BadToken })
}

pub async fn mark_setup_token_used(db: &mut PgConnection, cfg: &Config) -> sqlx::Result<()> {
    let Some(configured) = cfg.setup_token.as_deref() else { return Ok(()) };
    let mut used = used_tokens(db).await?;
    let f = fingerprint(configured);
    if !used.contains(&f) {
        used.push(f);
    }
    settings::set(db, "setup_tokens_used", &json!(used)).await
}

/// Stable random WebAuthn user handle for the single owner.
pub async fn webauthn_user_id(db: &mut PgConnection) -> sqlx::Result<Uuid> {
    if let Some(id) = settings::get(db, "webauthn_user_uuid").await?.and_then(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok())) {
        return Ok(id);
    }
    let id = Uuid::new_v4();
    settings::set(db, "webauthn_user_uuid", &json!(id.to_string())).await?;
    Ok(id)
}

/// Replaces all recovery codes; returns the new codes (shown once).
pub async fn replace_recovery_codes(db: &mut PgConnection, key: &[u8]) -> sqlx::Result<Vec<String>> {
    let codes: Vec<String> = (0..RECOVERY_CODE_COUNT).map(|_| tokens::recovery_code()).collect();
    sqlx::query("DELETE FROM recovery_codes").execute(&mut *db).await?;
    let digests: Vec<String> = codes.iter().map(|c| tokens::code_digest(key, c)).collect();
    sqlx::query("INSERT INTO recovery_codes (code_digest) SELECT * FROM UNNEST($1::text[])").bind(&digests).execute(&mut *db).await?;
    Ok(codes)
}

/// Marks a matching unused code as used; true exactly once per code.
pub async fn consume_recovery_code(db: &mut PgConnection, key: &[u8], code: &str) -> sqlx::Result<bool> {
    if !tokens::is_recovery_code(code) {
        return Ok(false);
    }
    let r = sqlx::query("UPDATE recovery_codes SET used_at = now() WHERE used_at IS NULL AND code_digest = $1")
        .bind(tokens::code_digest(key, code))
        .execute(db)
        .await?;
    Ok(r.rows_affected() == 1)
}

pub async fn recovery_codes_remaining(db: &mut PgConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM recovery_codes WHERE used_at IS NULL").fetch_one(db).await
}
