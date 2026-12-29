//! Coverage: one section of Connections to verify that every institution came through after
//! linking. Every institution with accounts is listed automatically, with the
//! accounts found, where they came from, the last sync, and whether balances,
//! transactions and holdings are actually present. Institutions you add to the
//! watch list also show up as "Not linked" until they arrive.

use axum::Form;
use axum::extract::{Path, State};
use axum::response::Redirect;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use uuid::Uuid;

use super::core::*;
use crate::state::AppState;

/// Facts about one account, straight from the database.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AccountFacts {
    pub id: Uuid,
    pub institution: String,
    pub name: String,
    pub account_type: String,
    pub hidden: bool,
    pub source: String,
    pub connection_id: Option<Uuid>,
    /// The account this is a second copy of.
    pub duplicate_of: Option<Uuid>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub balance_cents: Option<i64>,
    pub balance_date: Option<NaiveDate>,
    pub txn_count: i64,
    pub first_txn: Option<NaiveDate>,
    pub last_txn: Option<NaiveDate>,
    pub holdings: i64,
    pub has_loan_terms: bool,
    /// Checks the user chose to skip.
    pub skipped: Vec<String>,
    /// No name of its own, so the bank's name is tidied up.
    pub unnamed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Ok,
    Missing,
    /// You chose to skip it (say, nothing has happened there in a year).
    Skipped,
    /// Not expected for this kind of account.
    NotNeeded,
}

impl Check {
    pub fn label(&self) -> &'static str {
        match self {
            Check::Ok => "Yes",
            Check::Missing => "Missing",
            Check::Skipped => "Skipped",
            Check::NotNeeded => "N/A",
        }
    }
    /// The button next to it: ("skip" or "undo", its label).
    pub fn action(&self) -> Option<(&'static str, &'static str)> {
        match self {
            Check::Missing => Some(("skip", "Skip")),
            Check::Skipped => Some(("undo", "Undo")),
            _ => None,
        }
    }
    pub fn css(&self) -> &'static str {
        match self {
            Check::Ok => "ok",
            Check::Missing => "danger",
            Check::Skipped | Check::NotNeeded => "muted",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AccountCoverage {
    pub facts: AccountFacts,
    pub balance: Check,
    pub fresh: bool,
    pub transactions: Check,
    pub holdings: Check,
}

impl AccountCoverage {
    pub fn complete(&self) -> bool {
        matches!(self.balance, Check::Ok | Check::Skipped) && self.transactions != Check::Missing && self.holdings != Check::Missing
    }
}

/// An institution on the watch list: matched by name, ignoring case, spaces
/// and punctuation ("Capital One" matches "CAPITALONE"), on whole words only
/// ("Chase" doesn't match "Purchase").
#[derive(Clone, Debug)]
pub struct Watched {
    pub id: i64,
    pub name: String,
    pattern: regex::Regex,
}

impl Watched {
    pub fn new(id: i64, name: &str) -> Self {
        let words: Vec<String> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(regex::escape)
            .collect();
        let pattern = regex::Regex::new(&format!(r"(?i)\b{}\b", words.join(r"\W*"))).expect("escaped words always compile");
        Watched { id, name: name.trim().to_string(), pattern }
    }
}

impl AccountFacts {
    pub fn by_hand(&self) -> bool {
        self.source == "manual / CSV"
    }
    /// The balance as the app shows it: what you owe on a card or a loan is above zero.
    pub fn shown_cents(&self) -> Option<i64> {
        self.balance_cents.map(|c| crate::models::display_balance(&self.account_type, c))
    }
    /// A card or loan with something left to pay.
    pub fn owed(&self) -> bool {
        self.balance_cents != self.shown_cents() && self.shown_cents() > Some(0)
    }
    /// Where its data comes from, as a name.
    pub fn source_label(&self) -> &'static str {
        match self.source.as_str() {
            "manual / CSV" => "Added by hand",
            "disconnected" => "Disconnected",
            p => crate::models::provider_label(p),
        }
    }
}

/// Balance older than this many days counts as stale.
pub const STALE_DAYS: i64 = crate::models::STALE_DAYS;
/// One you update by hand gets a day longer.
const MANUAL_STALE_DAYS: i64 = 4;

/// What an account of this type should have once linked.
pub fn evaluate_account(f: AccountFacts, today: NaiveDate) -> AccountCoverage {
    let t = f.account_type.as_str();
    let skipped = |what: &str| f.skipped.iter().any(|s| s == what);
    let balance = if f.balance_cents.is_some() { Check::Ok } else { Check::Missing };
    // A balance you skipped (or didn't need) isn't "stale" either.
    let limit = if f.source == "manual / CSV" { MANUAL_STALE_DAYS } else { STALE_DAYS };
    let fresh = skipped("balance") || f.balance_date.is_some_and(|d| (today - d).num_days() <= limit);
    // Checking and card accounts need transactions (that's where spending shows up). Savings
    // (a HYSA may only post interest monthly), loans and investment accounts may not have any.
    let transactions = match t {
        "checking" | "credit_card" => {
            if f.txn_count > 0 { Check::Ok } else { Check::Missing }
        }
        _ => {
            if f.txn_count > 0 { Check::Ok } else { Check::NotNeeded }
        }
    };
    let holdings = match t {
        "brokerage" | "retirement" => {
            if f.holdings > 0 { Check::Ok } else { Check::Missing }
        }
        // An HSA may be all cash, so holdings are optional.
        "hsa" => {
            if f.holdings > 0 { Check::Ok } else { Check::NotNeeded }
        }
        _ => Check::NotNeeded,
    };
    let adjust = |c: Check, what: &str| if c == Check::Missing && skipped(what) { Check::Skipped } else { c };
    let (balance, transactions, holdings) = (adjust(balance, "balance"), adjust(transactions, "transactions"), adjust(holdings, "holdings"));
    AccountCoverage { facts: f, balance, fresh, transactions, holdings }
}

/// Which watched institution an account belongs to (first match wins).
pub fn match_watched(list: &[Watched], institution: &str, name: &str) -> Option<usize> {
    let hay = format!("{institution} {name}");
    list.iter().position(|w| w.pattern.is_match(&hay))
}

pub async fn load_watched(db: &mut sqlx::PgConnection) -> sqlx::Result<Vec<Watched>> {
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM watched_institutions ORDER BY created_at, id").fetch_all(db).await?;
    Ok(rows.iter().map(|(id, name)| Watched::new(*id, name)).collect())
}

const FACTS_SQL: &str = "SELECT a.id, a.institution, coalesce(nullif(a.display_name, ''), a.source_name) AS name, coalesce(a.display_name, '') = '' AS unnamed, a.coverage_skipped AS skipped, a.account_type, (a.hidden OR a.closed_on IS NOT NULL) AS hidden, a.connection_id, a.duplicate_of,
    CASE WHEN a.is_manual THEN 'manual / CSV' ELSE coalesce(c.provider, 'disconnected') END AS source,
    c.last_success_at,
    b.balance_cents, b.as_of_date AS balance_date,
    coalesce(t.n, 0) AS txn_count, t.first_txn, t.last_txn,
    coalesce(h.n, 0) AS holdings,
    coalesce(a.extra ? 'liability', false) AS has_loan_terms
  FROM (SELECT * FROM accounts WHERE NOT pending_import) a
  LEFT JOIN connections c ON c.id = a.connection_id
  LEFT JOIN LATERAL (SELECT balance_cents, as_of_date FROM balance_snapshots WHERE account_id = a.id ORDER BY as_of_date DESC LIMIT 1) b ON true
  LEFT JOIN LATERAL (SELECT count(*) AS n, min(posted_date) AS first_txn, max(posted_date) AS last_txn FROM transactions WHERE account_id = a.id) t ON true
  LEFT JOIN LATERAL (SELECT count(*) AS n FROM holding_snapshots WHERE account_id = a.id
      AND as_of_date = (SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = a.id)) h ON true
  ORDER BY a.institution, a.display_order, a.created_at";

pub async fn load(db: &mut sqlx::PgConnection) -> sqlx::Result<Vec<AccountFacts>> {
    let mut rows: Vec<AccountFacts> = sqlx::query_as(FACTS_SQL).fetch_all(db).await?;
    for f in rows.iter_mut().filter(|f| f.unnamed) {
        f.name = crate::models::tidy_name(&f.name);
    }
    Ok(rows)
}

/// The old Coverage page is now part of Connections.
pub async fn show() -> Redirect {
    Redirect::to("/settings/connections")
}

#[derive(Deserialize)]
pub struct WatchForm {
    name: String,
}

/// Adds an institution you're waiting on.
pub async fn watch(State(st): State<AppState>, ctx: Ctx, Form(f): Form<WatchForm>) -> Res {
    let name = f.name.trim();
    if name.is_empty() || name.chars().count() > 100 || !name.chars().any(char::is_alphanumeric) {
        return Ok(ctx.redirect_alert("/settings/connections", "Type the institution's name (up to 100 characters)"));
    }
    let added = sqlx::query("INSERT INTO watched_institutions (name) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(name)
        .execute(&st.db)
        .await?
        .rows_affected();
    let msg = if added == 0 { format!("{name} is already on the list") } else { format!("Watching for {name}") };
    Ok(ctx.redirect_notice("/settings/connections", &msg))
}

#[derive(Deserialize)]
pub struct SkipForm {
    check: String,
    /// "skip" or "undo".
    action: String,
}

/// Skips (or un-skips) one check on an account, so "Missing" stops counting against its institution.
pub async fn skip(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<SkipForm>) -> Res {
    if !["balance", "transactions", "holdings"].contains(&f.check.as_str()) {
        return Ok(ctx.redirect_alert("/settings/connections", "That isn't something that can be skipped"));
    }
    let sql = if f.action == "undo" {
        "UPDATE accounts SET coverage_skipped = array_remove(coverage_skipped, $2) WHERE id = $1"
    } else {
        "UPDATE accounts SET coverage_skipped = array_append(array_remove(coverage_skipped, $2), $2) WHERE id = $1"
    };
    sqlx::query(sql).bind(id).bind(&f.check).execute(&st.db).await?;
    Ok(ctx.redirect_notice("/settings/connections", if f.action == "undo" { "Skip removed" } else { "Skipped" }))
}

/// Takes an institution off the watch list (its accounts, if any, still show).
pub async fn unwatch(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    sqlx::query("DELETE FROM watched_institutions WHERE id = $1").bind(id).execute(&st.db).await?;
    Ok(ctx.redirect_notice("/settings/connections", "Removed from the watch list"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn facts(institution: &str, name: &str, t: &str) -> AccountFacts {
        AccountFacts {
            id: Uuid::new_v4(),
            institution: institution.into(),
            name: name.into(),
            account_type: t.into(),
            hidden: false,
            source: "simplefin".into(),
            connection_id: None,
            duplicate_of: None,
            last_success_at: None,
            balance_cents: Some(100),
            balance_date: Some(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()),
            txn_count: 3,
            first_txn: None,
            last_txn: None,
            holdings: 0,
            has_loan_terms: false,
            skipped: vec![],
            unnamed: false,
        }
    }

    fn list() -> Vec<Watched> {
        ["Big Broker", "Card Co", "Sky Bank", "Nelnet", "Rival", "Chase"].iter().enumerate().map(|(i, n)| Watched::new(i as i64, n)).collect()
    }

    #[test]
    fn matches_institutions_by_name() {
        let l = list();
        let found = |inst: &str, name: &str| match_watched(&l, inst, name).map(|i| l[i].name.as_str());
        assert_eq!(found("Big Broker LLC", "Individual"), Some("Big Broker"));
        assert_eq!(found("CardCo", "Rewards"), Some("Card Co"), "spaces don't matter");
        assert_eq!(found("Card-Co.", "Rewards"), Some("Card Co"), "nor punctuation");
        assert_eq!(found("SKY BANK", "High Yield Savings"), Some("Sky Bank"), "nor case");
        assert_eq!(found("Manual", "Nelnet Direct Loan"), Some("Nelnet"), "a manual account named for it counts");
        assert_eq!(found("Other Bank", "Savings"), None);
        assert_eq!(found("Card Coalition", "x"), None, "whole words only");
        assert_eq!(found("Purchase Bank", "x"), None, "Chase doesn't match inside Purchase");
        assert_eq!(Watched::new(1, "  A.B Bank  ").name, "A.B Bank", "names are trimmed");
        assert!(match_watched(&[Watched::new(1, "A.B")], "AxB Bank", "").is_none(), "a dot is punctuation, not a wildcard");
        assert!(match_watched(&[Watched::new(1, "A.B")], "A B Bank", "").is_some());
    }

    #[test]
    fn checks_reflect_what_actually_arrived() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let eval = |t: &str, txns: i64, holdings: i64| evaluate_account(AccountFacts { txn_count: txns, holdings, ..facts("Bank", "x", t) }, today).complete();
        assert!(!eval("credit_card", 0, 0), "a card without transactions");
        assert!(eval("hysa", 0, 0) && eval("loan", 0, 0), "savings and loans need only a balance");
        assert!(!eval("brokerage", 0, 0) && eval("retirement", 0, 4), "investments need holdings");
        let old = AccountFacts { balance_date: NaiveDate::from_ymd_opt(2026, 11, 1), ..facts("Bank", "x", "checking") };
        assert!(!evaluate_account(old, today).fresh);
        let skipped = evaluate_account(AccountFacts { txn_count: 0, skipped: vec!["transactions".into()], ..facts("Bank", "x", "credit_card") }, today);
        assert!(skipped.complete() && skipped.transactions == Check::Skipped);
    }
}
