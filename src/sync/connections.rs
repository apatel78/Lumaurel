//! Adding and removing data sources: SimpleFIN (setup token) and Plaid (Link).

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::Config;
use crate::providers::http::Http;
use crate::providers::plaid::{self, Item, PostError};
use crate::providers::{ProviderError, secret_box, simplefin};

/// Claims a SimpleFIN setup token and stores the access URL encrypted.
/// Reconnecting replaces the stored access on the existing connection, so
/// accounts and history stay linked.
pub async fn connect_simplefin(db: &PgPool, cfg: &Config, http: &dyn Http, setup_token: &str) -> Result<Uuid, String> {
    let access = simplefin::claim_setup_token(setup_token, http).await.map_err(|e: ProviderError| e.message)?;
    let enc = secret_box::encrypt(cfg.encryption_key.as_deref(), &access, secret_box::AAD_SIMPLEFIN)?;
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    // Two tabs connecting for the first time take turns, so there's only ever one SimpleFIN connection.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('connect_simplefin'))").execute(&mut *tx).await.map_err(|e| e.to_string())?;
    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM connections WHERE provider = 'simplefin'").fetch_optional(&mut *tx).await.map_err(|e| e.to_string())?;
    let id = if let Some(id) = existing {
        sqlx::query("UPDATE connections SET secret_encrypted = $2, last_messages = '[]', backoff_until = NULL WHERE id = $1")
            .bind(id)
            .bind(&enc)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        id
    } else {
        let id: Uuid = sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ('simplefin', 'SimpleFIN Bridge', $1) RETURNING id")
            .bind(&enc)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        // Re-attach SimpleFIN accounts left behind by a removed connection.
        sqlx::query(
            "UPDATE accounts SET connection_id = $1
             WHERE connection_id IS NULL AND NOT is_manual AND coalesce((extra ->> 'plaid')::boolean, false) = false",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        id
    };
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(id)
}

/// Deletes the stored credentials. Accounts and their history are kept.
pub async fn remove(db: &PgPool, cfg: &Config, http: &dyn Http, id: Uuid) -> Result<(), String> {
    let row: Option<(String, String)> = sqlx::query_as("SELECT provider, secret_encrypted FROM connections WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    let Some((provider, secret)) = row else { return Err("Connection not found".into()) };
    if provider == "plaid" {
        // Tells Plaid to forget the item (frees the Trial slot). Best effort.
        if let Ok(item) = read_item(cfg, &secret)
            && let Err(PostError::Api(e)) = plaid::post(cfg, http, "/item/remove", json!({ "access_token": item.access_token })).await {
                tracing::warn!("Plaid item/remove failed: {}", e.message);
            }
    }
    sqlx::query("DELETE FROM connections WHERE id = $1").bind(id).execute(db).await.map_err(|e| e.to_string())?;
    clear_leftovers(db).await.map_err(|e| e.to_string())
}

/// Removes what a deleted connection leaves behind when there's nothing in it: hidden duplicates with no
/// transactions, holdings or anything of yours. The account that counts keeps the balances it had from them.
pub async fn clear_leftovers(db: &PgPool) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let empty: Vec<Uuid> = sqlx::query_scalar(
        "SELECT a.id FROM accounts a
         WHERE a.connection_id IS NULL AND NOT a.is_manual AND a.duplicate_of IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM transactions t WHERE t.account_id = a.id OR t.merged_from = a.id)
           AND NOT EXISTS (SELECT 1 FROM holding_snapshots h WHERE h.account_id = a.id)
           AND NOT EXISTS (SELECT 1 FROM holding_costs c WHERE c.account_id = a.id)
           AND NOT EXISTS (SELECT 1 FROM csv_imports i WHERE i.account_id = a.id)
           AND NOT EXISTS (SELECT 1 FROM recurring r WHERE a.id IN (r.interest_account_id, r.loan_account_id))
           AND NOT EXISTS (SELECT 1 FROM accounts d WHERE d.duplicate_of = a.id)
         FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;
    if !empty.is_empty() {
        // Copied days would go with the account they came from; make them the counted account's own.
        sqlx::query("UPDATE balance_snapshots SET merged_from = NULL, source = regexp_replace(source, '^merged:', '') WHERE merged_from = ANY($1)")
            .bind(&empty)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM accounts WHERE id = ANY($1)").bind(&empty).execute(&mut *tx).await?;
        tracing::info!("Removed {} empty account(s) left by a deleted connection", empty.len());
    }
    tx.commit().await
}

pub fn read_item(cfg: &Config, secret_encrypted: &str) -> Result<Item, String> {
    let plain = secret_box::decrypt(cfg.encryption_key.as_deref(), secret_encrypted, secret_box::AAD_PLAID)?;
    serde_json::from_str(&plain).map_err(|_| "Stored Plaid access is unreadable".to_string())
}

fn require_plaid(cfg: &Config) -> Result<(), String> {
    if cfg.plaid_configured() {
        Ok(())
    } else {
        Err("Plaid isn't set up. Add its keys on the Connections page".into())
    }
}

fn wrap(r: Result<Value, PostError>) -> Result<Value, String> {
    r.map_err(|e| match e {
        PostError::Api(a) => a.message,
        PostError::Network(m) => m,
    })
}

/// A Link token for adding an institution, or with a connection for update mode (sign in again).
pub async fn create_link_token(db: &PgPool, cfg: &Config, http: &dyn Http, connection_id: Option<Uuid>) -> Result<String, String> {
    require_plaid(cfg)?;
    let mut body = json!({ "client_name": "Lumaurel", "language": "en", "country_codes": ["US"], "user": { "client_user_id": "owner" } });
    if let Some(uri) = &cfg.plaid_redirect_uri {
        body["redirect_uri"] = json!(uri);
    }
    if let Some(id) = connection_id {
        let secret: String = sqlx::query_scalar("SELECT secret_encrypted FROM connections WHERE id = $1 AND provider = 'plaid'")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Connection not found")?;
        body["access_token"] = json!(read_item(cfg, &secret)?.access_token);
        // Update mode with account selection: pick more accounts at the institution (and sign in
        // again if Plaid needs it).
        body["update"] = json!({ "account_selection_enabled": true });
        // Also ask for permission to share investments (holdings and cost basis): some brokerages, Fidelity among
        // them, keep that consent apart from the one given at first link, and send no holdings without it.
        body["additional_consented_products"] = json!(["investments"]);
    } else {
        body["products"] = json!(plaid::LINK_REQUIRED);
        body["optional_products"] = json!(plaid::LINK_OPTIONAL);
        body["transactions"] = json!({ "days_requested": 730 });
    }
    let mut r = plaid::post(cfg, http, "/link/token/create", body.clone()).await;
    // The address isn't on Plaid's list yet (the Connections page says how to add it). Most banks connect without it.
    if cfg.plaid_keys_saved && matches!(&r, Err(PostError::Api(e)) if e.message.to_lowercase().contains("redirect")) {
        body.as_object_mut().expect("an object").remove("redirect_uri");
        r = plaid::post(cfg, http, "/link/token/create", body).await;
    }
    let r = wrap(r)?;
    r["link_token"].as_str().map(str::to_string).ok_or_else(|| "Plaid did not return a link token".into())
}

/// Exchanges Link's public token and stores the access token encrypted.
pub async fn connect_plaid(db: &PgPool, cfg: &Config, http: &dyn Http, public_token: &str, institution: &str) -> Result<Uuid, String> {
    require_plaid(cfg)?;
    let r = wrap(plaid::post(cfg, http, "/item/public_token/exchange", json!({ "public_token": public_token })).await)?;
    let item = Item {
        access_token: r["access_token"].as_str().unwrap_or("").to_string(),
        item_id: r["item_id"].as_str().unwrap_or("").to_string(),
        institution: institution.to_string(),
    };
    let enc = secret_box::encrypt(cfg.encryption_key.as_deref(), &serde_json::to_string(&item).unwrap(), secret_box::AAD_PLAID)?;
    sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ('plaid', $1, $2) RETURNING id")
        .bind(format!("{institution} (Plaid)"))
        .bind(enc)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())
}

/// After update mode: clear the sign-in warning so the next sync tries again.
pub async fn mark_reconnected(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE connections SET last_messages = '[]', backoff_until = NULL WHERE id = $1 AND provider = 'plaid'").bind(id).execute(db).await?;
    Ok(())
}
