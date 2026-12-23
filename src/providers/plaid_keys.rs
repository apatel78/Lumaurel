//! Plaid's client ID and secret, pasted on the Connections page and stored encrypted. Keys in the
//! settings file (PLAID_CLIENT_ID and PLAID_SECRET) win over these.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;

use super::http::Http;
use super::plaid::{self, PostError};
use super::secret_box;
use crate::config::Config;
use crate::models::settings;

pub const SETTING: &str = "plaid_keys";
const LINKED: &str = "Your linked banks belong to the Plaid account you already use. Remove them from Plaid first";

#[derive(Serialize, Deserialize)]
struct Saved {
    client_id: String,
    secret: String,
    env: String,
}

fn apply(cfg: &Config, k: Saved) -> Config {
    let mut c = cfg.clone();
    // Plaid only sends people back to an https address, except in its sandbox.
    c.plaid_redirect_uri = (c.secure_cookies() || k.env == "sandbox").then(|| address(cfg));
    c.plaid_client_id = Some(k.client_id);
    c.plaid_secret = Some(k.secret);
    c.plaid_env = k.env;
    c.plaid_keys_saved = true;
    c
}

/// Where Plaid sends you after signing in on a bank's own site.
pub fn address(cfg: &Config) -> String {
    format!("{}/plaid-oauth", cfg.app_url)
}

async fn saved(db: &PgPool, cfg: &Config) -> Result<Option<Saved>, String> {
    let mut conn = db.acquire().await.map_err(|e| e.to_string())?;
    let Some(v) = settings::get(&mut conn, SETTING).await.map_err(|e| e.to_string())? else { return Ok(None) };
    let plain = secret_box::decrypt(cfg.encryption_key.as_deref(), v.as_str().unwrap_or(""), secret_box::AAD_PLAID_KEYS)?;
    serde_json::from_str(&plain).map(Some).map_err(|_| "Saved Plaid keys are unreadable".into())
}

/// The settings with the saved keys filled in, when the settings file has none.
pub async fn with_saved(db: &PgPool, cfg: &Arc<Config>) -> Arc<Config> {
    if cfg.plaid_configured() {
        return cfg.clone();
    }
    match saved(db, cfg).await {
        Ok(Some(k)) => Arc::new(apply(cfg, k)),
        Ok(None) => cfg.clone(),
        Err(e) => {
            tracing::error!("Couldn't read the saved Plaid keys: {e}");
            cfg.clone()
        }
    }
}

async fn has_banks(db: &PgPool) -> Result<bool, String> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM connections WHERE provider = 'plaid')").fetch_one(db).await.map_err(|e| e.to_string())
}

/// Checks the keys with Plaid and saves them. Real banks are tried first, then Plaid's test banks, so nobody has to say
/// which kind of secret they copied. Returns what to say.
pub async fn save(db: &PgPool, cfg: &Arc<Config>, http: &dyn Http, client_id: &str, secret: &str) -> Result<String, String> {
    if cfg.plaid_configured() {
        return Err("Plaid's keys are in the app's settings file. Change them there".into());
    }
    let (client_id, secret) = (client_id.trim(), secret.trim());
    if client_id.is_empty() || secret.is_empty() {
        return Err("Paste both the client ID and the secret".into());
    }
    let same_account = saved(db, cfg).await.ok().flatten().is_none_or(|k| k.client_id == client_id);
    if !same_account && has_banks(db).await? {
        return Err(LINKED.into());
    }
    let mut works = None;
    for env in ["production", "sandbox"] {
        let c = apply(cfg, Saved { client_id: client_id.into(), secret: secret.into(), env: env.into() });
        // The cheapest call that proves the keys: it reaches no bank and uses up no connection.
        match plaid::post(&c, http, "/institutions/get", json!({ "count": 1, "offset": 0, "country_codes": ["US"] })).await {
            Ok(_) => {
                works = Some(env);
                break;
            }
            Err(PostError::Api(e)) if e.code == "INVALID_API_KEYS" => {}
            Err(PostError::Api(e)) => return Err(format!("Plaid didn't accept those keys: {}", e.message)),
            Err(PostError::Network(m)) => return Err(m),
        }
    }
    let Some(env) = works else {
        return Err("Plaid didn't accept those keys. Copy the client ID and the Production secret again from Developers → Keys".into());
    };
    let plain = json!(Saved { client_id: client_id.into(), secret: secret.into(), env: env.into() }).to_string();
    let boxed = secret_box::encrypt(cfg.encryption_key.as_deref(), &plain, secret_box::AAD_PLAID_KEYS)?;
    settings::set(&mut *db.acquire().await.map_err(|e| e.to_string())?, SETTING, &json!(boxed)).await.map_err(|e| e.to_string())?;
    Ok(if env == "sandbox" { "Plaid is set up with its test banks. For real banks, use the Production secret" } else { "Plaid is set up. Now connect a bank" }.into())
}

/// Forgets the saved keys. Refused while banks are linked through them, since those would stop updating.
pub async fn remove(db: &PgPool) -> Result<(), String> {
    if has_banks(db).await? {
        return Err("Banks are still linked through Plaid. Remove them from Plaid first".into());
    }
    sqlx::query("DELETE FROM app_settings WHERE key = $1").bind(SETTING).execute(db).await.map_err(|e| e.to_string())?;
    Ok(())
}
