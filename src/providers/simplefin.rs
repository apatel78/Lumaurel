//! SimpleFIN Bridge client (https://www.simplefin.org/protocol.html).
//! Protocol v2 (connections + errlist), tolerating v1 (org, errors).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, NaiveDate};
use chrono_tz::Tz;
use regex::Regex;
use rust_decimal::Decimal;
use serde_json::Value;

use super::http::Http;
use super::{Account, ErrorKind, Holding, Message, OnRequest, Provider, ProviderError, Range, Snapshot, Txn, quantities};
use crate::money;

static RATE_LIMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)rate.?limit|too many requests|quota").unwrap());
const KNOWN_CODES: [&str; 5] = ["gen.api", "gen.auth", "con.auth", "act.failed", "act.missingdata"];
pub const BAD_TOKEN: &str = "That does not look like a SimpleFIN setup token";

pub struct Access {
    pub base: String,
    pub authorization: String,
}

pub struct SimpleFin {
    access_url: String,
    http: Arc<dyn Http>,
    tz: Tz,
    on_request: OnRequest,
}

/// Only SimpleFIN's own servers may be contacted, so a crafted setup token or
/// access URL can't point the server at internal addresses (SSRF).
fn allowed_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    // The last one is demo mode's pretend bank, which release builds need too.
    // `.test` names are reserved and never resolve, so it can't reach anything.
    h == "simplefin.org" || h.ends_with(".simplefin.org") || h == "bridge.example.test"
}

/// Decodes a setup token (base64 of a claim URL) and checks it is https.
pub fn decode_setup_token(token: &str) -> Result<url::Url, String> {
    let bytes = STANDARD.decode(token.trim()).map_err(|_| BAD_TOKEN.to_string())?;
    let decoded = String::from_utf8(bytes).map_err(|_| BAD_TOKEN.to_string())?;
    let url = url::Url::parse(decoded.trim()).map_err(|_| BAD_TOKEN.to_string())?;
    if url.host_str().is_none() {
        return Err(BAD_TOKEN.into());
    }
    if url.scheme() != "https" {
        return Err("The setup token must point to an https address".into());
    }
    if !url.host_str().is_some_and(allowed_host) || url.port().is_some_and(|p| p != 443) {
        return Err("This doesn't look like a SimpleFIN setup token (it points somewhere other than simplefin.org)".into());
    }
    Ok(url)
}

fn pct_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().to_string()
}

/// Splits an access URL into a credential-free base URL and a Basic auth header.
pub fn parse_access_url(access_url: &str) -> Result<Access, String> {
    let url = url::Url::parse(access_url.trim()).map_err(|_| "SimpleFIN access URL is not a URL".to_string())?;
    if url.scheme() != "https" {
        return Err("SimpleFIN access URL must be https".into());
    }
    let (user, pass) = match (url.username(), url.password()) {
        (u, Some(p)) if !u.is_empty() => (pct_decode(u), pct_decode(p)),
        _ => return Err("SimpleFIN access URL has no credentials".into()),
    };
    let host = url.host_str().ok_or("SimpleFIN access URL has no host")?;
    if !allowed_host(host) {
        return Err("SimpleFIN access URL must be on simplefin.org".into());
    }
    let port = match url.port() {
        Some(p) if p != 443 => format!(":{p}"),
        _ => String::new(),
    };
    let base = format!("https://{host}{port}{}", url.path().trim_end_matches('/'));
    Ok(Access { base, authorization: format!("Basic {}", STANDARD.encode(format!("{user}:{pass}"))) })
}

/// Exchanges a one-time setup token for the long-lived access URL.
pub async fn claim_setup_token(token: &str, http: &dyn Http) -> Result<String, ProviderError> {
    let claim = decode_setup_token(token).map_err(|m| ProviderError::new(m, ErrorKind::InvalidResponse))?;
    let res = http.call("POST", claim.as_str(), vec![], Some(String::new()), Duration::from_secs(30)).await.map_err(|e| {
        ProviderError::new(format!("Couldn't reach SimpleFIN ({}). Try again in a few minutes with the same token", e.message), ErrorKind::Network)
    })?;
    if res.status == 404 {
        return Err(ProviderError::with_status("SimpleFIN doesn't know this token. It may have been cut off: copy all of it and try again", ErrorKind::Auth, 404));
    }
    if res.status == 403 {
        return Err(ProviderError::with_status(
            "SimpleFIN says this token does not exist or was already claimed. Create a new token in SimpleFIN and try again; if you did not claim it yourself, revoke it there",
            ErrorKind::Auth,
            403,
        ));
    }
    if !(200..300).contains(&res.status) {
        return Err(ProviderError::with_status(format!("SimpleFIN isn't working right now (error {}). Try again in a few minutes with the same token", res.status), ErrorKind::Network, res.status));
    }
    let access = res.body.trim().to_string();
    parse_access_url(&access).map_err(|m| ProviderError::new(m, ErrorKind::InvalidResponse))?;
    Ok(access)
}

impl SimpleFin {
    pub fn new(access_url: String, http: Arc<dyn Http>, tz: Tz, on_request: OnRequest) -> Self {
        SimpleFin { access_url, http, tz, on_request }
    }
}

#[async_trait::async_trait]
impl Provider for SimpleFin {
    async fn fetch_snapshot(&self, range: Range) -> Result<Snapshot, ProviderError> {
        let a = parse_access_url(&self.access_url).map_err(|m| ProviderError::new(m, ErrorKind::Auth))?;
        let mut q = format!("version=2&start-date={}&end-date={}", range.start.timestamp(), range.finish.timestamp());
        if range.include_pending {
            q.push_str("&pending=1");
        }
        if !range.include_transactions {
            q.push_str("&balances-only=1");
        }
        let headers = vec![("Authorization".to_string(), a.authorization.clone()), ("Accept".to_string(), "application/json".to_string())];
        let res = match self.http.call("GET", &format!("{}/accounts?{q}", a.base), headers, None, Duration::from_secs(45)).await {
            Ok(r) => r,
            Err(e) => {
                (self.on_request)(-1);
                return Err(ProviderError::new(format!("Could not reach SimpleFIN: {}", e.message), ErrorKind::Network));
            }
        };
        (self.on_request)(res.status as i32);
        match res.status {
            403 => {
                return Err(ProviderError::with_status(
                    "SimpleFIN rejected the saved access. It needs a new setup token: paste one on the Connections page",
                    ErrorKind::Auth,
                    403,
                ));
            }
            402 => return Err(ProviderError::with_status("SimpleFIN says payment is required for your account", ErrorKind::Payment, 402)),
            429 => return Err(ProviderError::with_status("SimpleFIN rate limit reached", ErrorKind::RateLimit, 429)),
            s if !(200..300).contains(&s) => {
                return Err(ProviderError::with_status(format!("SimpleFIN returned an error ({s})"), ErrorKind::Network, s));
            }
            _ => {}
        }
        let body: Value = serde_json::from_str(&res.body)
            .map_err(|_| ProviderError::new("SimpleFIN sent an answer that couldn't be read. Try again in a while", ErrorKind::InvalidResponse))?;
        normalize(&body, self.tz)
    }
}

pub fn classify_code(code: Option<&str>) -> String {
    match code {
        None => "gen.".into(),
        Some(c) if KNOWN_CODES.contains(&c) => c.into(),
        Some(c) => {
            let prefix = c.split('.').next().unwrap_or("");
            if prefix.is_empty() { "gen.".into() } else { format!("{prefix}.") }
        }
    }
}

fn date(unix: i64, tz: Tz) -> NaiveDate {
    DateTime::from_timestamp(unix, 0).unwrap_or_default().with_timezone(&tz).date_naive()
}

fn text(h: &Value, f: &str) -> Option<String> {
    match h.get(f)? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn trim_or_none(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn protocol(msg: String) -> ProviderError {
    ProviderError::new(format!("SimpleFIN's answer had something missing ({msg}). Try again in a while"), ErrorKind::InvalidResponse)
}

/// Numbers may arrive as strings or JSON numbers.
fn numeric(h: &Value, f: &str) -> Result<Option<String>, ProviderError> {
    match h.get(f) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => Ok(Some(match n.as_f64() {
            Some(v) if !n.is_i64() && !n.is_u64() => money::format_f64(v),
            _ => n.to_string(),
        })),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(protocol(format!("{f} is not a number"))),
    }
}

fn int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn cents(s: &str) -> Result<i64, ProviderError> {
    money::parse_decimal(s).map_err(|m| ProviderError::new(m, ErrorKind::InvalidResponse))
}

fn required(h: &Value, f: &str, place: &str) -> Result<String, ProviderError> {
    text(h, f).ok_or_else(|| protocol(format!("{place}.{f} is missing")))
}

/// Maps a SimpleFIN account set into the provider-neutral snapshot.
pub fn normalize(set: &Value, tz: Tz) -> Result<Snapshot, ProviderError> {
    let accounts_node = set.get("accounts").and_then(Value::as_array).ok_or_else(|| protocol("accounts is missing".into()))?;
    let empty = vec![];
    let conns: HashMap<String, &Value> = set
        .get("connections")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .filter_map(|c| text(c, "conn_id").map(|id| (id, c)))
        .collect();
    let org_name = |c: &Value| text(c, "org_name").or_else(|| text(c, "name"));
    let mut messages: Vec<Message> = vec![];
    for e in set.get("errlist").and_then(Value::as_array).unwrap_or(&empty) {
        let msg = text(e, "msg").unwrap_or_default();
        let inst = text(e, "conn_id").and_then(|id| conns.get(&id).copied()).and_then(org_name);
        let code = if RATE_LIMIT.is_match(&msg) { "rate_limit".to_string() } else { classify_code(Some(&text(e, "code").unwrap_or_else(|| "gen".into()))) };
        messages.push(Message { code, message: msg, institution: inst, account_source_id: text(e, "account_id") });
    }
    // v1 servers (and some v2) send plain strings.
    for e in set.get("errors").and_then(Value::as_array).unwrap_or(&empty) {
        let msg = match e {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if messages.iter().any(|m| m.message == msg) {
            continue;
        }
        let code = if RATE_LIMIT.is_match(&msg) { "rate_limit" } else { "gen." };
        messages.push(Message::simple(code, msg));
    }

    let mut accounts = vec![];
    for (i, a) in accounts_node.iter().enumerate() {
        let place = format!("accounts.{i}");
        let id = required(a, "id", &place)?;
        let name = required(a, "name", &place)?;
        let conn_id = text(a, "conn_id");
        let org = a.get("org").filter(|o| o.is_object());
        let conn = conn_id.as_ref().and_then(|c| conns.get(c).copied());
        let institution = conn
            .and_then(org_name)
            .or_else(|| org.and_then(|o| text(o, "name").or_else(|| text(o, "domain"))))
            .unwrap_or_else(|| "Unknown institution".into());
        let currency = text(a, "currency").unwrap_or_else(|| "USD".into());
        let balance = numeric(a, "balance")?;
        let bd = a.get("balance-date").filter(|v| v.is_number());
        let (Some(balance), Some(bd)) = (balance, bd) else {
            return Err(protocol(format!("{place} has no balance")));
        };

        let mut txns = vec![];
        for t in a.get("transactions").and_then(Value::as_array).unwrap_or(&empty) {
            let posted = int(t.get("posted"));
            let pending = t.get("pending") == Some(&Value::Bool(true)) || posted == 0;
            let Some(amount) = numeric(t, "amount")? else { continue };
            let transacted = int(t.get("transacted_at"));
            txns.push(Txn {
                source_txn_id: required(t, "id", &format!("{place}.transactions"))?,
                posted_date: (posted > 0).then(|| date(posted, tz)),
                transacted_date: (transacted > 0).then(|| date(transacted, tz)),
                amount_cents: cents(&amount)?,
                description: text(t, "description").unwrap_or_default(),
                payee: trim_or_none(text(t, "payee")),
                memo: trim_or_none(text(t, "memo")),
                pending,
                raw: Some(t.clone()),
            });
        }

        let mut holdings = vec![];
        for h in a.get("holdings").and_then(Value::as_array).unwrap_or(&empty) {
            let (Some(hid), Some(mv)) = (text(h, "id"), numeric(h, "market_value")?) else { continue };
            let value = cents(&mv)?;
            let shares_text = numeric(h, "shares")?;
            let shares = quantities::parse(shares_text.as_deref()).unwrap_or(Decimal::ZERO);
            let symbol = trim_or_none(text(h, "symbol"));
            let desc = trim_or_none(text(h, "description"));
            let cost_basis = match (numeric(h, "cost_basis")?, numeric(h, "purchase_price")?) {
                (Some(c), _) => Some(cents(&c)?),
                // purchase_price is cost per share.
                (None, Some(p)) if shares_text.is_some() => quantities::total_from_per_share(cents(&p)?, &shares),
                _ => None,
            }
            // Some institutions (Fidelity, Robinhood) send 0 when they don't share the cost: unknown, not free.
            .filter(|c| *c != 0 || value == 0);
            holdings.push(Holding {
                source_holding_id: hid,
                name: desc.or_else(|| symbol.clone()).unwrap_or_else(|| "Unknown holding".into()),
                symbol,
                price_cents: quantities::price_per_share(value, &shares),
                quantity: shares,
                market_value_cents: value,
                cost_basis_cents: cost_basis,
                currency: trim_or_none(text(h, "currency")).unwrap_or_else(|| currency.clone()),
            });
        }
        let available = numeric(a, "available-balance")?;
        let src_conn = conn_id.clone().or_else(|| org.and_then(|o| text(o, "id").or_else(|| text(o, "domain"))));
        accounts.push(Account {
            source_account_id: id,
            source_conn_id: src_conn,
            institution,
            name,
            currency,
            balance_cents: cents(&balance)?,
            available_cents: available.map(|v| cents(&v)).transpose()?,
            balance_date: date(int(Some(bd)), tz),
            transactions: txns,
            holdings,
            type_hint: None,
            extra: a.get("extra").cloned(),
        });
    }
    Ok(Snapshot { accounts, messages })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_tokens_and_access_urls() {
        let token = STANDARD.encode("https://bridge.example.test/claim/abc");
        assert_eq!(decode_setup_token(&token).unwrap().host_str(), Some("bridge.example.test"));
        assert_eq!(decode_setup_token("not base64!").unwrap_err(), BAD_TOKEN);
        let http = STANDARD.encode("http://bridge.example.test/claim/abc");
        assert!(decode_setup_token(&http).unwrap_err().contains("https"));
        // Only simplefin.org may be contacted (no SSRF to internal addresses).
        for evil in ["https://169.254.169.254/x", "https://localhost/claim", "https://evil.example.com/claim", "https://simplefin.org.evil.com/claim"] {
            assert!(decode_setup_token(&STANDARD.encode(evil)).is_err(), "{evil}");
            assert!(parse_access_url(&evil.replace("https://", "https://u:p@")).is_err(), "{evil}");
        }
        assert!(decode_setup_token(&STANDARD.encode("https://beta-bridge.simplefin.org/simplefin/claim/abc")).is_ok());
        let a = parse_access_url("https://us%40er:p%3Ass@bridge.example.test/simplefin/").unwrap();
        assert_eq!(a.base, "https://bridge.example.test/simplefin");
        assert_eq!(a.authorization, format!("Basic {}", STANDARD.encode("us@er:p:ss")));
        assert!(parse_access_url("https://bridge.example.test/simplefin").is_err());
    }

    #[test]
    fn normalizes_accounts_transactions_holdings_and_messages() {
        let body = serde_json::json!({
            "errlist": [{"code": "con.auth", "msg": "Please reauthenticate", "conn_id": "c1"}],
            "connections": [{"conn_id": "c1", "name": "Chase", "org_name": "Chase Bank"}],
            "accounts": [{
                "id": "A1", "conn_id": "c1", "name": "Sapphire", "currency": "USD", "balance": "-123.45",
                "balance-date": 1_790_000_000,
                "transactions": [
                    {"id": "T1", "posted": 1_790_000_000, "amount": "-12.34", "description": "SQ *COFFEE", "payee": " Coffee "},
                    {"id": "T2", "posted": 0, "transacted_at": 1_790_000_000, "amount": -5.5, "description": "PENDING THING"}
                ],
                "holdings": [
                    {"id": "H1", "symbol": "VTI", "shares": "2", "market_value": "500.00", "purchase_price": "200"},
                    {"id": "H2", "symbol": "AMD", "shares": "1", "market_value": "150.00", "cost_basis": "0"}
                ]
            }]
        });
        let s = normalize(&body, chrono_tz::America::New_York).unwrap();
        assert_eq!(s.messages[0].code, "con.auth");
        assert_eq!(s.messages[0].institution.as_deref(), Some("Chase Bank"));
        let a = &s.accounts[0];
        assert_eq!(a.institution, "Chase Bank");
        assert_eq!(a.balance_cents, -12_345);
        assert_eq!(a.transactions[0].amount_cents, -1234);
        assert_eq!(a.transactions[0].payee.as_deref(), Some("Coffee"));
        assert!(a.transactions[1].pending);
        assert_eq!(a.transactions[1].amount_cents, -550);
        assert_eq!(a.holdings[0].price_cents, Some(25_000));
        assert_eq!(a.holdings[0].cost_basis_cents, Some(40_000));
        // 0 means the institution doesn't say, not that it was free.
        assert_eq!(a.holdings[1].cost_basis_cents, None);
        assert!(normalize(&serde_json::json!({}), chrono_tz::UTC).is_err());
    }
}
