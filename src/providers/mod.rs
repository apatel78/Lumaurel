//! Provider-neutral shapes every data source maps into. Money is whole cents.

pub mod http;
pub mod plaid;
pub mod plaid_keys;
pub mod quantities;
pub mod secret_box;
pub mod simplefin;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::Value;

/// posted_date is None while pending with no posted date.
#[derive(Clone, Debug)]
pub struct Txn {
    pub source_txn_id: String,
    pub posted_date: Option<NaiveDate>,
    pub transacted_date: Option<NaiveDate>,
    pub amount_cents: i64,
    pub description: String,
    pub payee: Option<String>,
    pub memo: Option<String>,
    pub pending: bool,
    pub raw: Option<Value>,
}

/// price_cents: today's price per share, when it can be worked out.
#[derive(Clone, Debug)]
pub struct Holding {
    pub source_holding_id: String,
    pub symbol: Option<String>,
    pub name: String,
    pub quantity: Decimal,
    pub price_cents: Option<i64>,
    pub market_value_cents: i64,
    pub cost_basis_cents: Option<i64>,
    pub currency: String,
}

/// balance_cents uses the provider's sign (negative = owed). type_hint is set when the provider says (Plaid does).
#[derive(Clone, Debug)]
pub struct Account {
    pub source_account_id: String,
    pub source_conn_id: Option<String>,
    pub institution: String,
    pub name: String,
    pub currency: String,
    pub balance_cents: i64,
    pub available_cents: Option<i64>,
    pub balance_date: NaiveDate,
    pub transactions: Vec<Txn>,
    pub holdings: Vec<Holding>,
    pub type_hint: Option<String>,
    pub extra: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub institution: Option<String>,
    #[serde(rename = "accountSourceId", skip_serializing_if = "Option::is_none")]
    pub account_source_id: Option<String>,
}

impl Message {
    pub fn simple(code: impl Into<String>, message: impl Into<String>) -> Self {
        Message { code: code.into(), message: message.into(), institution: None, account_source_id: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub accounts: Vec<Account>,
    pub messages: Vec<Message>,
}

/// start inclusive, finish exclusive.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub start: DateTime<Utc>,
    pub finish: DateTime<Utc>,
    pub include_transactions: bool,
    pub include_pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Auth,
    Payment,
    RateLimit,
    Network,
    InvalidResponse,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Auth => "auth",
            ErrorKind::Payment => "payment",
            ErrorKind::RateLimit => "rate_limit",
            ErrorKind::Network => "network",
            ErrorKind::InvalidResponse => "invalid_response",
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub message: String,
    pub kind: ErrorKind,
    pub status: Option<u16>,
}

impl ProviderError {
    pub fn new(message: impl Into<String>, kind: ErrorKind) -> Self {
        ProviderError { message: message.into(), kind, status: None }
    }
    pub fn with_status(message: impl Into<String>, kind: ErrorKind, status: u16) -> Self {
        ProviderError { message: message.into(), kind, status: Some(status) }
    }
    /// Likely to work if asked again soon: no answer, or the source's own trouble. Not a refusal, a bill or "slow down".
    pub fn passing(&self) -> bool {
        self.status.map_or(self.kind == ErrorKind::Network, |s| s >= 500)
    }
}

/// Called with the HTTP status (or -1 on network failure) of every request, for the request budget.
pub type OnRequest = Box<dyn Fn(i32) + Send + Sync>;

#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    async fn fetch_snapshot(&self, range: Range) -> Result<Snapshot, ProviderError>;
}
