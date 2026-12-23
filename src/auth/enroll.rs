//! One-time links for adding a passkey on another device (usually your iPhone
//! after setting up on your computer). Made only while signed in, shown as a QR
//! code, valid for 10 minutes and usable once. Opening one starts a restricted
//! session that can do nothing except register a new passkey.

use chrono::{DateTime, Duration, Utc};
use sqlx::PgConnection;

use super::tokens;

pub const LINK_MINUTES: i64 = 10;

fn digest(key: &[u8], token: &str) -> String {
    tokens::hmac_hex(key, &format!("enroll:{token}"))
}

/// Creates a link token; returns it and its expiry. Older unused links are revoked.
pub async fn create(db: &mut PgConnection, key: &[u8], now: DateTime<Utc>) -> sqlx::Result<(String, DateTime<Utc>)> {
    let token = tokens::random(32);
    let expires = now + Duration::minutes(LINK_MINUTES);
    sqlx::query("UPDATE enroll_links SET expires_at = $1 WHERE used_at IS NULL AND expires_at > $1").bind(now).execute(&mut *db).await?;
    sqlx::query("DELETE FROM enroll_links WHERE expires_at < $1 - interval '30 days'").bind(now).execute(&mut *db).await?;
    sqlx::query("INSERT INTO enroll_links (token_digest, created_at, expires_at) VALUES ($1, $2, $3)")
        .bind(digest(key, &token))
        .bind(now)
        .bind(expires)
        .execute(&mut *db)
        .await?;
    Ok((token, expires))
}

/// Ends every unused link: a device that's signed out mustn't get back in with one it made earlier.
pub async fn cancel(db: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM enroll_links WHERE used_at IS NULL").execute(db).await?;
    Ok(())
}

/// True exactly once for a valid, unexpired token.
pub async fn consume(db: &mut PgConnection, key: &[u8], token: &str, now: DateTime<Utc>) -> sqlx::Result<bool> {
    if token.is_empty() || token.len() > 100 {
        return Ok(false);
    }
    let r = sqlx::query("UPDATE enroll_links SET used_at = $2 WHERE token_digest = $1 AND used_at IS NULL AND expires_at > $2")
        .bind(digest(key, token))
        .bind(now)
        .execute(db)
        .await?;
    Ok(r.rows_affected() == 1)
}

/// An inline SVG QR code for the link.
pub fn qr_svg(url: &str) -> String {
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => code
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(220, 220)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build(),
        Err(_) => String::new(),
    }
}
