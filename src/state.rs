//! Shared application state: database pool, settings, HTTP client, passkey verifier and derived keys.

use std::sync::Arc;

use axum_extra::extract::cookie::Key;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::PgPool;
use webauthn_rs::{Webauthn, WebauthnBuilder};

use crate::config::Config;
use crate::providers::http::Http;

/// Keys derived from SECRET_KEY_BASE, one per purpose, so none is reused.
pub struct Keys {
    pub sessions: Vec<u8>,
    pub recovery: Vec<u8>,
    pub enroll: Vec<u8>,
    pub agent: Vec<u8>,
    pub cookies: Key,
}

pub fn derive(secret: &str, label: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
    mac.update(label.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

impl Keys {
    pub fn new(secret: &str) -> Self {
        let mut cookie_key = derive(secret, "cookies-1");
        cookie_key.extend(derive(secret, "cookies-2"));
        Keys {
            sessions: derive(secret, "owner-sessions"),
            recovery: derive(secret, "recovery-codes"),
            enroll: derive(secret, "enroll-links"),
            agent: derive(secret, "agent-tokens"),
            cookies: Key::from(&cookie_key),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub cfg: Arc<Config>,
    pub http: Arc<dyn Http>,
    pub webauthn: Arc<Webauthn>,
    pub keys: Arc<Keys>,
}

impl AppState {
    pub fn new(db: PgPool, cfg: Config, http: Arc<dyn Http>) -> Result<Self, String> {
        let origin = url::Url::parse(&cfg.app_url).map_err(|_| "APP_URL is not a URL".to_string())?;
        let rp_id = cfg.rp_id();
        let webauthn = WebauthnBuilder::new(&rp_id, &origin)
            .map_err(|e| format!("Passkey setup failed for APP_URL: {e}"))?
            .rp_name("Lumaurel")
            .build()
            .map_err(|e| format!("Passkey setup failed: {e}"))?;
        let keys = Keys::new(&cfg.secret_key_base);
        Ok(AppState { db, cfg: Arc::new(cfg), http, webauthn: Arc::new(webauthn), keys: Arc::new(keys) })
    }
}

impl axum::extract::FromRef<AppState> for Key {
    fn from_ref(s: &AppState) -> Key {
        s.keys.cookies.clone()
    }
}
