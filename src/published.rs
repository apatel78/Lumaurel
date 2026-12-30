//! Small files of public facts (card rates, IRS limits) read from the project's page once a day, so they arrive without
//! updating the app.

use chrono::{DateTime, Duration, Utc};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sqlx::PgConnection;

use crate::models::settings;
use crate::providers::http::Http;

#[derive(Serialize, Deserialize)]
struct Kept<T> {
    asked_at: DateTime<Utc>,
    catalog: Option<T>,
}

/// The last good copy of `url`, asked for again after a day. `key`: the setting it's kept in. `read` refuses one that makes no sense.
pub async fn latest<T: Serialize + DeserializeOwned>(db: &mut PgConnection, http: &dyn Http, now: DateTime<Utc>, url: &str, key: &str, read: fn(&str) -> Option<T>) -> sqlx::Result<Option<T>> {
    let kept: Option<Kept<T>> = settings::get(db, key).await?.and_then(|v| serde_json::from_value(v).ok());
    let mut have = None;
    if let Some(k) = kept {
        if now - k.asked_at <= Duration::days(1) {
            return Ok(k.catalog);
        }
        have = k.catalog;
    }
    let answer = http.call("GET", url, vec![], None, std::time::Duration::from_secs(4)).await;
    if let Some(c) = answer.ok().filter(|r| r.status == 200).and_then(|r| read(&r.body)) {
        have = Some(c);
    }
    // Kept when it failed too, so a page never waits for it twice in a day.
    let keep = Kept { asked_at: now, catalog: have };
    settings::set(db, key, &serde_json::json!(keep)).await?;
    Ok(keep.catalog)
}
