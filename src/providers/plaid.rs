//! Plaid (free Trial plan) for institutions SimpleFIN doesn't cover. Uses
//! /accounts/get, /transactions/get (by date window, so history backfill works
//! like SimpleFIN), /investments/holdings/get and /liabilities/get (loan rate,
//! minimum payment, due date). Each call is skipped quietly when the institution
//! doesn't offer that product, so a loan-only or HSA-only login still syncs.
//! Plaid amounts are positive for money out; they are flipped so negative means
//! money out everywhere.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::http::Http;
use super::{Account, ErrorKind, Holding, Message, OnRequest, Provider, ProviderError, Range, Snapshot, Txn, quantities};
use crate::config::Config;
use crate::money;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub access_token: String,
    pub item_id: String,
    pub institution: String,
    /// What it was linked for: "bank", "investments" or "loans" (older items: empty = bank).
    #[serde(default)]
    pub purpose: String,
}

/// Plaid Link only lists institutions that support every product in `products`,
/// so the required product depends on what you're linking. The rest are optional.
pub fn link_products(purpose: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    match purpose {
        "investments" => (vec!["investments"], vec!["transactions"]),
        "loans" => (vec!["liabilities"], vec!["transactions"]),
        _ => (vec!["transactions"], vec!["investments", "liabilities"]),
    }
}

pub fn normalize_purpose(p: Option<&str>) -> &'static str {
    match p.unwrap_or("") {
        "investments" => "investments",
        "loans" => "loans",
        _ => "bank",
    }
}

#[derive(Debug)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    pub status: u16,
}

pub enum PostError {
    Api(ApiError),
    Network(String),
}

const LOGIN_CODES: [&str; 4] = ["ITEM_LOGIN_REQUIRED", "PENDING_EXPIRATION", "INVALID_CREDENTIALS", "ACCESS_NOT_GRANTED"];
/// "This institution or item doesn't have that product": skip the call, keep syncing.
const SKIP_CODES: [&str; 8] = [
    "PRODUCTS_NOT_SUPPORTED",
    "NO_INVESTMENT_ACCOUNTS",
    "PRODUCT_NOT_ENABLED",
    "INVALID_PRODUCT",
    "NO_INVESTMENT_AUTH_ACCOUNTS",
    "NO_LIABILITY_ACCOUNTS",
    "ADDITIONAL_CONSENT_REQUIRED",
    "NO_ACCOUNTS",
];
static RETIREMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\A(401a|401k|403b|457b|ira|roth|roth 401k|sep ira|simple ira|sarsep|keogh|pension|retirement|tsp|thrift savings plan|lif|lira|rrsp|rrif|tfsa|529)\z").unwrap()
});

pub fn base_url(cfg: &Config) -> &'static str {
    if cfg.plaid_env == "production" { "https://production.plaid.com" } else { "https://sandbox.plaid.com" }
}

pub async fn post(cfg: &Config, http: &dyn Http, path: &str, mut body: Value) -> Result<Value, PostError> {
    body["client_id"] = json!(cfg.plaid_client_id);
    body["secret"] = json!(cfg.plaid_secret);
    let headers = vec![("Content-Type".into(), "application/json".into()), ("Plaid-Version".into(), "2020-09-14".into())];
    let res = http
        .call("POST", &format!("{}{path}", base_url(cfg)), headers, Some(body.to_string()), Duration::from_secs(45))
        .await
        .map_err(|e| PostError::Network(format!("Could not reach Plaid: {}", e.message)))?;
    let node: Value = serde_json::from_str(&res.body).unwrap_or(json!({}));
    if !(200..300).contains(&res.status) {
        let code = node["error_code"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP_{}", res.status));
        let msg = [&node["display_message"], &node["error_message"]]
            .iter()
            .filter_map(|v| v.as_str())
            .find(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Plaid returned {}", res.status));
        return Err(PostError::Api(ApiError { code, message: msg, status: res.status }));
    }
    Ok(node)
}

pub fn account_type(kind: &str, subtype: &str) -> &'static str {
    let sub = subtype.to_lowercase();
    if sub == "hsa" || sub == "health reimbursement arrangement" {
        return "hsa";
    }
    match kind {
        "depository" => {
            if ["checking", "paypal", "prepaid"].contains(&sub.as_str()) { "checking" } else { "savings" }
        }
        "credit" => "credit_card",
        "loan" => "loan",
        "investment" => {
            if RETIREMENT.is_match(&sub) { "retirement" } else { "brokerage" }
        }
        _ => "other",
    }
}

fn cents(v: &Value) -> Option<i64> {
    v.as_f64().and_then(|f| money::from_f64(f).ok())
}

fn date(v: &Value) -> Option<NaiveDate> {
    v.as_str().and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

#[allow(clippy::too_many_arguments)]
pub fn normalize(
    institution: &str,
    item_id: &str,
    accounts: &[Value],
    txns: &[Value],
    holdings: &[Value],
    securities: &[Value],
    liabilities: &Value,
    balance_date: NaiveDate,
) -> Vec<Account> {
    let sec_by_id: HashMap<&str, &Value> = securities.iter().filter_map(|s| s["security_id"].as_str().map(|id| (id, s))).collect();
    accounts
        .iter()
        .map(|a| {
            let kind = account_type(a["type"].as_str().unwrap_or(""), a["subtype"].as_str().unwrap_or(""));
            let owed = kind == "credit_card" || kind == "loan";
            let bal = &a["balances"];
            let current = cents(&bal["current"]).unwrap_or(0);
            let account_id = a["account_id"].as_str().unwrap_or("").to_string();
            let list = txns
                .iter()
                .filter(|t| t["account_id"].as_str() == Some(&account_id))
                .filter_map(|t| {
                    Some(Txn {
                        source_txn_id: t["transaction_id"].as_str()?.to_string(),
                        posted_date: date(&t["date"]),
                        transacted_date: date(&t["authorized_date"]),
                        amount_cents: -cents(&t["amount"])?,
                        description: t["name"].as_str().unwrap_or("").to_string(),
                        payee: t["merchant_name"].as_str().map(str::to_string),
                        memo: None,
                        pending: t["pending"] == json!(true),
                        raw: Some(t.clone()),
                    })
                })
                .collect();
            let hs = holdings
                .iter()
                .filter(|h| h["account_id"].as_str() == Some(&account_id))
                .filter_map(|h| {
                    let sec = h["security_id"].as_str().and_then(|id| sec_by_id.get(id));
                    let qty = h["quantity"].as_f64().and_then(|f| quantities::parse(Some(&money::format_f64(f)))).unwrap_or(Decimal::ZERO);
                    let value = cents(&h["institution_value"])?;
                    let sym = sec.and_then(|s| s["ticker_symbol"].as_str()).map(str::to_string);
                    let name = sec.and_then(|s| s["name"].as_str()).map(str::to_string).or_else(|| sym.clone()).unwrap_or_else(|| "Unknown holding".into());
                    Some(Holding {
                        source_holding_id: h["security_id"].as_str().unwrap_or("").to_string(),
                        symbol: sym,
                        name,
                        price_cents: cents(&h["institution_price"]).or_else(|| quantities::price_per_share(value, &qty)),
                        quantity: qty,
                        market_value_cents: value,
                        cost_basis_cents: cents(&h["cost_basis"]),
                        currency: h["iso_currency_code"].as_str().unwrap_or("USD").to_string(),
                    })
                })
                .collect();
            let name = a["official_name"].as_str().filter(|s| !s.is_empty()).or(a["name"].as_str()).unwrap_or("Account").to_string();
            let mut extra = json!({ "plaid": true, "type": a["type"], "subtype": a["subtype"] });
            if let Some(l) = liability_for(liabilities, &account_id) {
                extra["liability"] = l;
            }
            Account {
                source_account_id: account_id,
                source_conn_id: Some(item_id.to_string()),
                institution: institution.to_string(),
                name,
                currency: bal["iso_currency_code"].as_str().unwrap_or("USD").to_string(),
                balance_cents: if owed { -current } else { current },
                available_cents: cents(&bal["available"]),
                balance_date,
                transactions: list,
                holdings: hs,
                type_hint: Some(kind.to_string()),
                extra: Some(extra),
            }
        })
        .collect()
}

/// The loan or card terms from /liabilities/get for one account, in a small fixed shape
/// that the Loans page shows: rate, minimum payment, due date, payoff date, status.
pub fn liability_for(liabilities: &Value, account_id: &str) -> Option<Value> {
    for (kind, list) in [("student", &liabilities["student"]), ("credit", &liabilities["credit"]), ("mortgage", &liabilities["mortgage"])] {
        let Some(l) = list.as_array().and_then(|a| a.iter().find(|l| l["account_id"].as_str() == Some(account_id))) else { continue };
        let rate = match kind {
            "student" => l["interest_rate_percentage"].as_f64(),
            "mortgage" => l["interest_rate"]["percentage"].as_f64(),
            _ => l["aprs"].as_array().and_then(|a| a.iter().find(|x| x["apr_type"] == "purchase_apr").or(a.first())).and_then(|x| x["apr_percentage"].as_f64()),
        };
        let min = l["minimum_payment_amount"].as_f64().or_else(|| l["next_monthly_payment"].as_f64());
        let next_due = l["next_payment_due_date"].as_str();
        let out = json!({
            "kind": kind,
            "interest_rate_percent": rate,
            "minimum_payment_cents": min.and_then(|f| money::from_f64(f).ok()),
            "next_payment_due_date": next_due,
            "last_payment_cents": l["last_payment_amount"].as_f64().and_then(|f| money::from_f64(f).ok()),
            "last_payment_date": l["last_payment_date"].as_str(),
            "origination_principal_cents": l["origination_principal_amount"].as_f64().and_then(|f| money::from_f64(f).ok()),
            "outstanding_interest_cents": l["outstanding_interest_amount"].as_f64().and_then(|f| money::from_f64(f).ok()),
            "expected_payoff_date": l["expected_payoff_date"].as_str().or(l["maturity_date"].as_str()),
            "loan_name": l["loan_name"].as_str(),
            "status": l["loan_status"]["type"].as_str(),
            "repayment_plan": l["repayment_plan"]["description"].as_str().or(l["repayment_plan"]["type"].as_str()),
        });
        return Some(out);
    }
    None
}

pub struct Plaid {
    item: Item,
    cfg: Arc<Config>,
    http: Arc<dyn Http>,
    on_request: OnRequest,
}

impl Plaid {
    pub fn new(item: Item, cfg: Arc<Config>, http: Arc<dyn Http>, on_request: OnRequest) -> Self {
        Plaid { item, cfg, http, on_request }
    }

    async fn call(&self, path: &str, mut body: Value) -> Result<Value, PostError> {
        body["access_token"] = json!(self.item.access_token);
        post(&self.cfg, self.http.as_ref(), path, body).await
    }

    async fn fetch(&self, range: Range) -> Result<Snapshot, PostError> {
        let mut messages = vec![];
        let accounts = self.call("/accounts/get", json!({})).await?["accounts"].as_array().cloned().unwrap_or_default();
        let mut txns: Vec<Value> = vec![];
        if range.include_transactions {
            let start = self.cfg.local_date(range.start).to_string();
            let finish = self.cfg.local_date(range.finish - chrono::Duration::milliseconds(1)).to_string();
            let mut offset = 0usize;
            let r: Result<(), PostError> = async {
                while offset < 50_000 {
                    let page = self
                        .call("/transactions/get", json!({ "start_date": start, "end_date": finish, "options": { "count": 500, "offset": offset } }))
                        .await?;
                    let list = page["transactions"].as_array().cloned().unwrap_or_default();
                    let n = list.len();
                    txns.extend(list);
                    offset += n;
                    if n == 0 || offset as u64 >= page["total_transactions"].as_u64().unwrap_or(0) {
                        break;
                    }
                }
                Ok(())
            }
            .await;
            match r {
                Ok(()) => {}
                Err(PostError::Api(e)) if e.code == "PRODUCT_NOT_READY" => messages.push(Message {
                    code: "plaid.not_ready".into(),
                    message: format!("{}: Plaid is still loading history; it will arrive on a later sync.", self.item.institution),
                    institution: Some(self.item.institution.clone()),
                    account_source_id: None,
                }),
                // Loan-only or HSA-only logins often have no transactions product: balances still sync.
                Err(PostError::Api(e)) if SKIP_CODES.contains(&e.code.as_str()) => messages.push(Message {
                    code: "plaid.no_transactions".into(),
                    message: format!("{}: transactions aren't available through Plaid for this login ({}); balances still sync.", self.item.institution, e.code),
                    institution: Some(self.item.institution.clone()),
                    account_source_id: None,
                }),
                Err(e) => return Err(e),
            }
        }
        let (mut holdings, mut securities) = (vec![], vec![]);
        let investing = accounts.iter().any(|a| a["type"] == "investment" || a["subtype"] == "hsa");
        if range.include_pending && investing {
            match self.call("/investments/holdings/get", json!({})).await {
                Ok(h) => {
                    holdings = h["holdings"].as_array().cloned().unwrap_or_default();
                    securities = h["securities"].as_array().cloned().unwrap_or_default();
                }
                Err(PostError::Api(e)) if SKIP_CODES.contains(&e.code.as_str()) => {}
                Err(e) => return Err(e),
            }
        }
        let mut liabilities = json!({});
        let owes = accounts.iter().any(|a| a["type"] == "loan" || a["type"] == "credit");
        if range.include_pending && owes {
            match self.call("/liabilities/get", json!({})).await {
                Ok(l) => liabilities = l["liabilities"].clone(),
                Err(PostError::Api(e)) if SKIP_CODES.contains(&e.code.as_str()) => {}
                Err(e) => return Err(e),
            }
        }
        (self.on_request)(200);
        let kept: Vec<Value> = if range.include_pending { txns } else { txns.into_iter().filter(|t| t["pending"] != json!(true)).collect() };
        let accounts = normalize(&self.item.institution, &self.item.item_id, &accounts, &kept, &holdings, &securities, &liabilities, self.cfg.today());
        Ok(Snapshot { accounts, messages })
    }
}

#[async_trait::async_trait]
impl Provider for Plaid {
    async fn fetch_snapshot(&self, range: Range) -> Result<Snapshot, ProviderError> {
        match self.fetch(range).await {
            Ok(s) => Ok(s),
            Err(PostError::Network(m)) => {
                (self.on_request)(-1);
                Err(ProviderError::new(m, ErrorKind::Network))
            }
            Err(PostError::Api(e)) => {
                (self.on_request)(e.status as i32);
                if LOGIN_CODES.contains(&e.code.as_str()) {
                    return Err(ProviderError::with_status(
                        format!("{} needs you to sign in again. Use Reconnect on More → Connections.", self.item.institution),
                        ErrorKind::Auth,
                        e.status,
                    ));
                }
                if e.code == "RATE_LIMIT_EXCEEDED" {
                    return Err(ProviderError::with_status(e.message, ErrorKind::RateLimit, 429));
                }
                Err(ProviderError::with_status(format!("Plaid ({}): {}", self.item.institution, e.message), ErrorKind::InvalidResponse, e.status))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_plaid_types_and_flips_signs() {
        assert_eq!(account_type("depository", "checking"), "checking");
        assert_eq!(account_type("investment", "roth"), "retirement");
        assert_eq!(account_type("investment", "hsa"), "hsa");
        assert_eq!(account_type("loan", "student"), "loan");
        let accounts = vec![json!({"account_id": "L1", "type": "loan", "subtype": "student", "name": "Loan", "balances": {"current": 18450.22}})];
        let txns = vec![json!({"account_id": "L1", "transaction_id": "t1", "date": "2026-11-01", "amount": -350.0, "name": "Payment"})];
        let out = normalize("Loan Servicer", "item", &accounts, &txns, &[], &[], &json!({}), NaiveDate::from_ymd_opt(2026, 11, 2).unwrap());
        assert_eq!(out[0].balance_cents, -1_845_022);
        assert_eq!(out[0].transactions[0].amount_cents, 35_000);
        assert!(out[0].extra.as_ref().unwrap().get("liability").is_none());
    }

    #[test]
    fn student_loan_terms_come_from_liabilities() {
        let accounts = vec![json!({"account_id": "L1", "type": "loan", "subtype": "student", "name": "Direct Loan", "balances": {"current": 18450.22}})];
        let liabilities = json!({"student": [{
            "account_id": "L1", "interest_rate_percentage": 4.99, "minimum_payment_amount": 212.5,
            "next_payment_due_date": "2026-12-28", "expected_payoff_date": "2034-06-28",
            "loan_status": {"type": "repayment"}, "repayment_plan": {"type": "standard", "description": "Standard Repayment"},
            "last_payment_amount": 212.5, "last_payment_date": "2026-11-28", "origination_principal_amount": 27000.0
        }]});
        let out = normalize("Loan Servicer", "item", &accounts, &[], &[], &[], &liabilities, NaiveDate::from_ymd_opt(2026, 12, 2).unwrap());
        let l = &out[0].extra.as_ref().unwrap()["liability"];
        assert_eq!(l["kind"], "student");
        assert_eq!(l["interest_rate_percent"], 4.99);
        assert_eq!(l["minimum_payment_cents"], 21_250);
        assert_eq!(l["next_payment_due_date"], "2026-12-28");
        assert_eq!(l["status"], "repayment");
        assert_eq!(l["repayment_plan"], "Standard Repayment");
        assert_eq!(l["origination_principal_cents"], 2_700_000);
    }

    #[test]
    fn link_requires_the_product_that_matches_the_purpose() {
        assert_eq!(link_products("loans").0, vec!["liabilities"]);
        assert_eq!(link_products("investments").0, vec!["investments"]);
        assert_eq!(link_products("bank").0, vec!["transactions"]);
        assert_eq!(normalize_purpose(Some("loans")), "loans");
        assert_eq!(normalize_purpose(Some("<script>")), "bank");
        assert_eq!(normalize_purpose(None), "bank");
    }
}
