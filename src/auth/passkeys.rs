//! Passkey registration and sign-in with webauthn-rs. User verification is
//! required: your device unlocks its passkey with Face ID, Touch ID or a PIN.
//! No username or password. The ceremony state lives in webauthn_challenges,
//! found by a random id in a short-lived cookie.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Duration, Utc};
use serde_json::Value;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;
use webauthn_rs::prelude::*;

use super::{owner, tokens};

/// How long a started ceremony stays valid.
pub const CHALLENGE_SECONDS: i64 = 300;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct PasskeyRow {
    pub id: Uuid,
    pub passkey: Value,
    pub device_label: String,
    pub backed_up: bool,
    pub created_at: chrono::DateTime<Utc>,
    pub last_used_at: Option<chrono::DateTime<Utc>>,
}

pub async fn all(db: &mut PgConnection) -> sqlx::Result<Vec<PasskeyRow>> {
    sqlx::query_as("SELECT id, passkey, device_label, backed_up, created_at, last_used_at FROM passkeys ORDER BY created_at")
        .fetch_all(db)
        .await
}

fn parsed(rows: &[PasskeyRow]) -> Vec<Passkey> {
    rows.iter().filter_map(|r| serde_json::from_value::<Passkey>(r.passkey.clone()).ok()).collect()
}

fn cred_id_string(id: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(id)
}

async fn save_state(db: &mut PgConnection, purpose: &str, state: Value) -> sqlx::Result<String> {
    let id = tokens::random(24);
    sqlx::query("DELETE FROM webauthn_challenges WHERE created_at < now() - interval '1 hour'").execute(&mut *db).await?;
    sqlx::query("INSERT INTO webauthn_challenges (id, purpose, state) VALUES ($1, $2, $3)").bind(&id).bind(purpose).bind(state).execute(&mut *db).await?;
    Ok(id)
}

/// Takes (and deletes) a ceremony's state; None when missing, for another purpose, or too old.
async fn take_state(db: &mut PgConnection, purpose: &str, id: &str) -> sqlx::Result<Option<Value>> {
    if id.is_empty() || id.len() > 100 {
        return Ok(None);
    }
    let row: Option<(String, Value, chrono::DateTime<Utc>)> =
        sqlx::query_as("DELETE FROM webauthn_challenges WHERE id = $1 RETURNING purpose, state, created_at").bind(id).fetch_optional(db).await?;
    Ok(row.filter(|(p, _, at)| p == purpose && Utc::now() - *at <= Duration::seconds(CHALLENGE_SECONDS)).map(|(_, s, _)| s))
}

/// Options for navigator.credentials.create, and the ceremony id for the cookie.
pub async fn registration_options(db: &mut PgConnection, webauthn: &Webauthn) -> anyhow::Result<(Value, String)> {
    let user_id = owner::webauthn_user_id(db).await?;
    let existing = parsed(&all(db).await?);
    let exclude: Vec<CredentialID> = existing.iter().map(|p| p.cred_id().clone()).collect();
    let (ccr, state) = webauthn.start_passkey_registration(user_id, "owner", "Lumaurel owner", Some(exclude))?;
    let id = save_state(db, "register", serde_json::to_value(&state)?).await?;
    Ok((serde_json::to_value(&ccr)?, id))
}

/// Verifies a new passkey and stores it. None when verification fails.
pub async fn complete_registration(db: &mut PgConnection, webauthn: &Webauthn, credential: Value, ceremony: &str, label: &str) -> sqlx::Result<Option<Uuid>> {
    let Some(state) = take_state(db, "register", ceremony).await? else { return Ok(None) };
    let Ok(state) = serde_json::from_value::<PasskeyRegistration>(state) else { return Ok(None) };
    let Ok(reg) = serde_json::from_value::<RegisterPublicKeyCredential>(credential) else { return Ok(None) };
    let Ok(pk) = webauthn.finish_passkey_registration(&reg, &state) else { return Ok(None) };
    let label: String = label.trim().chars().take(60).collect();
    let label = if label.is_empty() { "Passkey".to_string() } else { label };
    let backed_up = serde_json::to_value(&pk).ok().and_then(|v| v.pointer("/cred/backup_state").and_then(Value::as_bool)).unwrap_or(false);
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO passkeys (credential_id, passkey, device_label, backed_up) VALUES ($1, $2, $3, $4)
         ON CONFLICT (credential_id) DO NOTHING RETURNING id",
    )
    .bind(cred_id_string(pk.cred_id().as_ref()))
    .bind(serde_json::to_value(&pk).unwrap())
    .bind(label)
    .bind(backed_up)
    .fetch_optional(db)
    .await?;
    Ok(id)
}

/// Options for navigator.credentials.get (every passkey of yours is allowed), and the ceremony id.
pub async fn authentication_options(db: &mut PgConnection, webauthn: &Webauthn) -> anyhow::Result<(Value, String)> {
    let keys = parsed(&all(db).await?);
    if keys.is_empty() {
        anyhow::bail!("Sign-in isn't available");
    }
    let (rcr, state) = webauthn.start_passkey_authentication(&keys)?;
    let id = save_state(db, "login", serde_json::to_value(&state)?).await?;
    Ok((serde_json::to_value(&rcr)?, id))
}

/// Verifies a sign-in assertion. Returns the passkey's row id, or None on any mismatch.
pub async fn complete_authentication(db: &mut PgConnection, webauthn: &Webauthn, credential: Value, ceremony: &str) -> sqlx::Result<Option<Uuid>> {
    let Some(state) = take_state(db, "login", ceremony).await? else { return Ok(None) };
    let Ok(state) = serde_json::from_value::<PasskeyAuthentication>(state) else { return Ok(None) };
    let Ok(cred) = serde_json::from_value::<PublicKeyCredential>(credential) else { return Ok(None) };
    let Ok(result) = webauthn.finish_passkey_authentication(&cred, &state) else { return Ok(None) };
    let cid = cred_id_string(result.cred_id().as_ref());
    let row: Option<PasskeyRow> =
        sqlx::query_as("SELECT id, passkey, device_label, backed_up, created_at, last_used_at FROM passkeys WHERE credential_id = $1")
            .bind(&cid)
            .fetch_optional(&mut *db)
            .await?;
    let Some(row) = row else { return Ok(None) };
    let Ok(mut pk) = serde_json::from_value::<Passkey>(row.passkey.clone()) else { return Ok(None) };
    pk.update_credential(&result);
    sqlx::query("UPDATE passkeys SET passkey = $2, backed_up = $3, last_used_at = now() WHERE id = $1")
        .bind(row.id)
        .bind(serde_json::to_value(&pk).unwrap())
        .bind(result.backup_state())
        .execute(db)
        .await?;
    Ok(Some(row.id))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    /// With how many other sessions it signed out.
    Yes(u64),
    /// Never the last passkey, which would lock you out.
    Last,
    Missing,
}

/// Removes a passkey and signs out whatever it had signed in, except the session asking (`current`). A session from before
/// this was recorded could be anyone's, so those go too.
pub async fn remove(db: &mut PgConnection, id: Uuid, current: &str) -> sqlx::Result<Removed> {
    let mut tx = db.begin().await?;
    // One removal at a time, or two together could each see the other's passkey still there.
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM passkeys ORDER BY id FOR UPDATE").fetch_all(&mut *tx).await?;
    if !ids.contains(&id) {
        return Ok(Removed::Missing);
    }
    if ids.len() < 2 {
        return Ok(Removed::Last);
    }
    sqlx::query("DELETE FROM passkeys WHERE id = $1").bind(id).execute(&mut *tx).await?;
    let out = sqlx::query("DELETE FROM owner_sessions WHERE (passkey_id = $1 OR passkey_id IS NULL) AND id <> $2").bind(id).bind(current).execute(&mut *tx).await?;
    super::enroll::cancel(&mut tx).await?;
    tx.commit().await?;
    Ok(Removed::Yes(out.rows_affected()))
}

/// False when there's no such passkey.
pub async fn rename(db: &mut PgConnection, id: Uuid, label: &str) -> sqlx::Result<bool> {
    let label: String = label.trim().chars().take(60).collect();
    let r = sqlx::query("UPDATE passkeys SET device_label = $2 WHERE id = $1").bind(id).bind(label).execute(db).await?;
    Ok(r.rows_affected() == 1)
}
