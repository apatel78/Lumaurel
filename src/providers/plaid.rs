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
}

/// Plaid Link only lists institutions that support every product it requires, and needs at
/// least one. Plaid: "all institutions that support Investments, and virtually all that support
/// Liabilities, also support Transactions", so requiring Transactions lists banks, cards,
/// brokerages, HSAs and loan servicers alike. Investments and Liabilities are optional: fetched
/// wherever offered, never narrowing the list.
pub const LINK_REQUIRED: [&str; 1] = ["transactions"];
pub const LINK_OPTIONAL: [&str; 2] = ["investments", "liabilities"];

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

/// Message code for "Plaid hasn't finished loading this login's transactions": the window has to be asked for again.
pub const NOT_READY: &str = "plaid.not_ready";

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

/// Says why Plaid sent no `what` ("holdings", "investment activity") for an investing login, instead of staying quiet:
/// with no holdings from Plaid, another source's copy of the account (which may lack cost basis) is the one that is kept.
fn investments_note(institution: &str, what: &str, code: Option<&str>) -> Message {
    let message = match code {
        Some("ADDITIONAL_CONSENT_REQUIRED") => format!(
            "{institution}: Plaid needs your permission to share {what}. Press Allow investments next to it on the Connections page"
        ),
        Some("PRODUCT_NOT_READY") => format!("{institution}: Plaid is still loading {what}; it will arrive on a later sync"),
        Some(code) => format!("{institution}: Plaid isn't providing {what} for this login ({code})"),
        None => format!("{institution}: Plaid sent no {what} for this login"),
    };
    Message { code: "plaid.no_investments".into(), message, institution: Some(institution.to_string()), account_source_id: None }
}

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
    let parsed: Result<Value, _> = serde_json::from_str(&res.body);
    // Taken for an empty answer, a garbled one would look like every pending charge had been dropped.
    if (200..300).contains(&res.status) && !matches!(&parsed, Ok(v) if v.is_object()) {
        return Err(PostError::Network("Plaid sent an answer that couldn't be read. Try again in a while".into()));
    }
    let node = parsed.unwrap_or(json!({}));
    if !(200..300).contains(&res.status) {
        let code = node["error_code"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP_{}", res.status));
        let msg = [&node["display_message"], &node["error_message"]]
            .iter()
            .filter_map(|v| v.as_str())
            .find(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Plaid isn't working right now (error {}). Try again in a while", res.status));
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
    investment_txns: &[Value],
    holdings: &[Value],
    securities: &[Value],
    liabilities: &Value,
    balance_date: NaiveDate,
) -> Vec<Account> {
    let sec_by_id: HashMap<&str, &Value> = securities.iter().filter_map(|s| s["security_id"].as_str().map(|id| (id, s))).collect();
    accounts
        .iter()
        .map(|a| {
            let mut kind = account_type(a["type"].as_str().unwrap_or(""), a["subtype"].as_str().unwrap_or(""));
            // Plaid has no type for a high-yield one, but its name often says so.
            let named = |k: &str| a[k].as_str().is_some_and(|n| crate::models::guess_account_type(n, institution, false) == "hysa");
            if kind == "savings" && (named("name") || named("official_name")) {
                kind = "hysa";
            }
            let owed = kind == "credit_card" || kind == "loan";
            let bal = &a["balances"];
            let current = cents(&bal["current"]).unwrap_or(0);
            let account_id = a["account_id"].as_str().unwrap_or("").to_string();
            let mut list: Vec<Txn> = txns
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
            // Investment activity (buys, sells, dividends, deposits, splits). If Plaid also sent
            // a cash movement through /transactions/get, that copy is kept and this one dropped.
            let cash: std::collections::HashSet<(Option<NaiveDate>, i64)> = list.iter().map(|t| (t.posted_date, t.amount_cents)).collect();
            list.extend(
                investment_txns
                    .iter()
                    .filter(|t| t["account_id"].as_str() == Some(&account_id))
                    .filter_map(|t| investment_txn(t, &sec_by_id))
                    .filter(|t| t.amount_cents == 0 || !cash.contains(&(t.posted_date, t.amount_cents))),
            );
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
            // The mask (last digits of the account number) is how a second copy from another source is recognized.
            let mut extra = json!({ "plaid": true, "type": a["type"], "subtype": a["subtype"], "mask": a["mask"] });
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

/// One /investments/transactions/get entry. Plaid's amount is positive when cash leaves the
/// account (a buy); flipped like every other amount. The description leads with what happened
/// ("Dividend: VOO", "Split: NVDA") so contributions and splits are easy to tell apart.
fn investment_txn(t: &Value, sec_by_id: &HashMap<&str, &Value>) -> Option<Txn> {
    let id = t["investment_transaction_id"].as_str()?;
    let sec = t["security_id"].as_str().and_then(|id| sec_by_id.get(id));
    let ticker = sec.and_then(|s| s["ticker_symbol"].as_str()).filter(|s| !s.is_empty() && !s.starts_with("CUR:"));
    let name = t["name"].as_str().filter(|s| !s.is_empty()).or(ticker).unwrap_or("Investment activity");
    let subtype = t["subtype"].as_str().or(t["type"].as_str()).unwrap_or("").replace('_', " ");
    let description = if subtype.is_empty() || name.to_lowercase().contains(&subtype.to_lowercase()) {
        name.to_string()
    } else {
        let mut label = subtype.clone();
        label[..1].make_ascii_uppercase();
        format!("{label}: {name}")
    };
    // A workplace plan's contribution goes straight into a fund, and Plaid reports it as a buy. It is money
    // arriving in the plan, which is how SimpleFIN has it: the same sign lets the two be recognized as one.
    let contribution = t["type"] == "buy" && t["subtype"] == "contribution";
    let amount = cents(&t["amount"]).unwrap_or(0);
    let qty = t["quantity"].as_f64().filter(|q| *q != 0.0);
    let memo = qty.map(|q| {
        let shares = money::format_f64(q.abs());
        match t["price"].as_f64().filter(|p| *p > 0.0).and_then(|p| money::from_f64(p).ok()) {
            Some(p) => format!("{shares} shares at {}", money::format(p)),
            None => format!("{shares} shares"),
        }
    });
    Some(Txn {
        source_txn_id: format!("inv:{id}"),
        posted_date: date(&t["date"]),
        transacted_date: None,
        amount_cents: if contribution { amount.abs() } else { -amount },
        description,
        payee: ticker.map(str::to_string),
        memo,
        pending: false,
        raw: Some(t.clone()),
    })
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

    fn not_ready(&self, what: &str) -> Message {
        Message {
            code: NOT_READY.into(),
            message: format!("{}: Plaid is still loading {what}; it will arrive on a later sync", self.item.institution),
            institution: Some(self.item.institution.clone()),
            account_source_id: None,
        }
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
                Err(PostError::Api(e)) if e.code == "PRODUCT_NOT_READY" => messages.push(self.not_ready("history")),
                // Loan-only or HSA-only logins often have no transactions product: balances still sync.
                Err(PostError::Api(e)) if SKIP_CODES.contains(&e.code.as_str()) => messages.push(Message {
                    code: "plaid.no_transactions".into(),
                    message: format!("{}: transactions aren't available through Plaid for this login ({}); balances still sync", self.item.institution, e.code),
                    institution: Some(self.item.institution.clone()),
                    account_source_id: None,
                }),
                Err(e) => return Err(e),
            }
        }
        let (mut holdings, mut securities) = (vec![], vec![]);
        let investing = accounts.iter().any(|a| a["type"] == "investment" || a["subtype"] == "hsa");
        let mut investment_txns: Vec<Value> = vec![];
        if range.include_transactions && investing {
            let start = self.cfg.local_date(range.start).to_string();
            let finish = self.cfg.local_date(range.finish - chrono::Duration::milliseconds(1)).to_string();
            let mut offset = 0usize;
            let r: Result<(), PostError> = async {
                while offset < 50_000 {
                    let page = self
                        .call("/investments/transactions/get", json!({ "start_date": start, "end_date": finish, "options": { "count": 500, "offset": offset } }))
                        .await?;
                    let list = page["investment_transactions"].as_array().cloned().unwrap_or_default();
                    let n = list.len();
                    investment_txns.extend(list);
                    securities.extend(page["securities"].as_array().cloned().unwrap_or_default());
                    offset += n;
                    if n == 0 || offset as u64 >= page["total_investment_transactions"].as_u64().unwrap_or(0) {
                        break;
                    }
                }
                Ok(())
            }
            .await;
            match r {
                Ok(()) => {}
                Err(PostError::Api(e)) if e.code == "PRODUCT_NOT_READY" => messages.push(self.not_ready("investment activity")),
                // Not offered for this login: holdings and balances still sync.
                Err(PostError::Api(e)) if SKIP_CODES.contains(&e.code.as_str()) => {
                    messages.push(investments_note(&self.item.institution, "investment activity", Some(&e.code)))
                }
                Err(e) => return Err(e),
            }
        }
        if range.include_pending && investing {
            match self.call("/investments/holdings/get", json!({})).await {
                Ok(h) => {
                    holdings = h["holdings"].as_array().cloned().unwrap_or_default();
                    securities.extend(h["securities"].as_array().cloned().unwrap_or_default());
                    if holdings.is_empty() {
                        messages.push(investments_note(&self.item.institution, "holdings", None));
                    }
                }
                // Not worth losing the balances and transactions over: every routine sync asks for holdings again.
                Err(PostError::Api(e)) if e.code == "PRODUCT_NOT_READY" || SKIP_CODES.contains(&e.code.as_str()) => {
                    messages.push(investments_note(&self.item.institution, "holdings", Some(&e.code)))
                }
                Err(e) => return Err(e),
            }
        }
        let mut liabilities = json!({});
        let owes = accounts.iter().any(|a| a["type"] == "loan" || a["type"] == "credit");
        if range.include_pending && owes {
            match self.call("/liabilities/get", json!({})).await {
                Ok(l) => liabilities = l["liabilities"].clone(),
                Err(PostError::Api(e)) if e.code == "PRODUCT_NOT_READY" || SKIP_CODES.contains(&e.code.as_str()) => {}
                Err(e) => return Err(e),
            }
        }
        (self.on_request)(200);
        let kept: Vec<Value> = if range.include_pending { txns } else { txns.into_iter().filter(|t| t["pending"] != json!(true)).collect() };
        let accounts = normalize(&self.item.institution, &self.item.item_id, &accounts, &kept, &investment_txns, &holdings, &securities, &liabilities, self.cfg.today());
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
                        format!("{} needs you to sign in again. Press Sign in again next to it on the Connections page", self.item.institution),
                        ErrorKind::Auth,
                        e.status,
                    ));
                }
                if e.code == "RATE_LIMIT_EXCEEDED" {
                    // Plaid's own text ("rate limit exceeded for attempts to access this item…") says nothing about what happens next.
                    return Err(ProviderError::with_status(
                        format!("Plaid ({}) asked us to slow down (too many requests); this link pauses for a day", self.item.institution),
                        ErrorKind::RateLimit,
                        429,
                    ));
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
    fn says_why_there_are_no_holdings() {
        let consent = investments_note("Fidelity", "holdings", Some("ADDITIONAL_CONSENT_REQUIRED"));
        assert!(consent.message.contains("Fidelity") && consent.message.contains("permission") && consent.message.contains("Allow investments"), "{}", consent.message);
        assert!(investments_note("Fidelity", "holdings", Some("PRODUCT_NOT_ENABLED")).message.contains("PRODUCT_NOT_ENABLED"));
        assert!(investments_note("Fidelity", "holdings", None).message.contains("sent no holdings"));
        assert!(!consent.code.starts_with("error"), "a heads-up, not a failure");
    }

    #[test]
    fn maps_plaid_types_and_flips_signs() {
        assert_eq!(account_type("depository", "checking"), "checking");
        assert_eq!(account_type("investment", "roth"), "retirement");
        assert_eq!(account_type("investment", "hsa"), "hsa");
        assert_eq!(account_type("loan", "student"), "loan");
        let accounts = vec![json!({"account_id": "L1", "type": "loan", "subtype": "student", "name": "Loan", "balances": {"current": 18450.22}})];
        let txns = vec![json!({"account_id": "L1", "transaction_id": "t1", "date": "2026-11-01", "amount": -350.0, "name": "Payment"})];
        let out = normalize("Loan Servicer", "item", &accounts, &txns, &[], &[], &[], &json!({}), NaiveDate::from_ymd_opt(2026, 11, 2).unwrap());
        assert_eq!(out[0].balance_cents, -1_845_022);
        assert_eq!(out[0].transactions[0].amount_cents, 35_000);
        assert!(out[0].extra.as_ref().unwrap().get("liability").is_none());
    }

    #[test]
    fn a_plan_contribution_is_money_in_and_an_ordinary_buy_is_money_out() {
        let t = |subtype: &str| json!({ "investment_transaction_id": "1", "type": "buy", "subtype": subtype, "name": "FUND", "quantity": 0.5, "amount": 50.0, "date": "2026-12-15" });
        assert_eq!(investment_txn(&t("contribution"), &HashMap::new()).unwrap().amount_cents, 5_000);
        assert_eq!(investment_txn(&t("buy"), &HashMap::new()).unwrap().amount_cents, -5_000);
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
        let out = normalize("Loan Servicer", "item", &accounts, &[], &[], &[], &[], &liabilities, NaiveDate::from_ymd_opt(2026, 12, 2).unwrap());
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
    fn investment_activity_arrives_once_with_what_happened() {
        let accounts = vec![json!({"account_id": "R1", "type": "investment", "subtype": "roth", "name": "Roth IRA", "balances": {"current": 1000.0}})];
        let securities = vec![json!({"security_id": "S1", "ticker_symbol": "VOO", "name": "Vanguard S&P 500 ETF"})];
        // The same $500 deposit also came through /transactions/get.
        let txns = vec![json!({"transaction_id": "T1", "account_id": "R1", "date": "2026-12-01", "amount": -500.0, "name": "ACH Deposit"})];
        let inv = vec![
            json!({"investment_transaction_id": "I1", "account_id": "R1", "security_id": "S1", "date": "2026-12-02", "name": "VOO", "type": "buy", "subtype": "buy", "quantity": 1.5, "price": 600.0, "amount": 900.0}),
            json!({"investment_transaction_id": "I2", "account_id": "R1", "security_id": "S1", "date": "2026-12-15", "name": "Vanguard S&P 500 ETF", "type": "cash", "subtype": "dividend", "quantity": 0.0, "amount": -12.34}),
            json!({"investment_transaction_id": "I3", "account_id": "R1", "security_id": "S1", "date": "2026-12-16", "name": "VOO", "type": "transfer", "subtype": "split", "quantity": 3.0, "amount": 0.0}),
            json!({"investment_transaction_id": "I4", "account_id": "R1", "date": "2026-12-01", "name": "ACH Deposit", "type": "cash", "subtype": "deposit", "amount": -500.0}),
        ];
        let out = normalize("Robinhood", "item", &accounts, &txns, &inv, &[], &securities, &json!({}), NaiveDate::from_ymd_opt(2026, 12, 17).unwrap());
        let t: Vec<(&str, i64, &str)> = out[0].transactions.iter().map(|t| (t.source_txn_id.as_str(), t.amount_cents, t.description.as_str())).collect();
        assert_eq!(
            t,
            vec![("T1", 50_000, "ACH Deposit"), ("inv:I1", -90_000, "Buy: VOO"), ("inv:I2", 1234, "Dividend: Vanguard S&P 500 ETF"), ("inv:I3", 0, "Split: VOO")],
            "the deposit isn't counted twice"
        );
        assert_eq!(out[0].transactions[1].memo.as_deref(), Some("1.5 shares at $600"));
        assert_eq!(out[0].transactions[1].payee.as_deref(), Some("VOO"));
    }

    #[test]
    fn logins_saved_with_a_purpose_still_load() {
        let item: Item = serde_json::from_str(r#"{"access_token":"t","item_id":"i","institution":"Robinhood","purpose":"investments"}"#).unwrap();
        assert_eq!(item.institution, "Robinhood");
        assert_eq!(LINK_REQUIRED, ["transactions"], "the one product every listed institution must have");
    }
}