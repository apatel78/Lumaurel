//! Coverage: one screen to verify that every institution came through after
//! linking. For each institution you expect (and any others that showed up) it
//! lists the accounts found, where they came from, the last sync, and whether
//! balances, transactions and holdings are actually present.

use askama::Template;
use axum::extract::State;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use uuid::Uuid;

use super::core::*;
use crate::config::ExpectedInstitution;
use crate::state::AppState;
use crate::ui;

/// Facts about one account, straight from the database.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AccountFacts {
    pub id: Uuid,
    pub institution: String,
    pub name: String,
    pub account_type: String,
    pub hidden: bool,
    pub source: String,
    pub connection_label: Option<String>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub balance_cents: Option<i64>,
    pub balance_date: Option<NaiveDate>,
    pub txn_count: i64,
    pub first_txn: Option<NaiveDate>,
    pub last_txn: Option<NaiveDate>,
    pub holdings: i64,
    pub has_loan_terms: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Ok,
    Missing,
    /// Not expected for this kind of account.
    NotNeeded,
}

impl Check {
    pub fn label(&self) -> &'static str {
        match self {
            Check::Ok => "yes",
            Check::Missing => "missing",
            Check::NotNeeded => "n/a",
        }
    }
    pub fn css(&self) -> &'static str {
        match self {
            Check::Ok => "ok",
            Check::Missing => "danger",
            Check::NotNeeded => "muted",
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
        self.balance == Check::Ok && self.transactions != Check::Missing && self.holdings != Check::Missing
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Verified,
    Partial,
    Stale,
    NotLinked,
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Status::Verified => "Verified",
            Status::Partial => "Partly there",
            Status::Stale => "Stale",
            Status::NotLinked => "Not linked",
        }
    }
    pub fn css(&self) -> &'static str {
        match self {
            Status::Verified => "ok",
            Status::Partial | Status::Stale => "warn",
            Status::NotLinked => "danger",
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstitutionCoverage {
    pub name: String,
    pub purpose: String,
    pub likely_source: String,
    pub expected: bool,
    pub status: Status,
    pub accounts: Vec<AccountCoverage>,
}

/// Balance older than this many days counts as stale.
pub const STALE_DAYS: i64 = 4;

/// What an account of this type should have once linked.
pub fn evaluate_account(f: AccountFacts, today: NaiveDate) -> AccountCoverage {
    let t = f.account_type.as_str();
    let balance = if f.balance_cents.is_some() { Check::Ok } else { Check::Missing };
    let fresh = f.balance_date.is_some_and(|d| (today - d).num_days() <= STALE_DAYS);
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
    AccountCoverage { facts: f, balance, fresh, transactions, holdings }
}

fn status_of(accounts: &[AccountCoverage]) -> Status {
    if accounts.is_empty() {
        Status::NotLinked
    } else if accounts.iter().any(|a| !a.complete()) {
        Status::Partial
    } else if accounts.iter().any(|a| !a.fresh) {
        Status::Stale
    } else {
        Status::Verified
    }
}

/// Which expected institution an account belongs to (first match wins).
pub fn match_expected(list: &[ExpectedInstitution], institution: &str, name: &str) -> Option<usize> {
    let hay = format!("{institution} {name}");
    list.iter().position(|e| e.pattern.is_match(&hay))
}

/// Groups accounts under the expected institutions, then lists any others by their own name.
pub fn evaluate(list: &[ExpectedInstitution], facts: Vec<AccountFacts>, today: NaiveDate) -> Vec<InstitutionCoverage> {
    let mut expected: Vec<InstitutionCoverage> = list
        .iter()
        .map(|e| InstitutionCoverage {
            name: e.name.clone(),
            purpose: e.purpose.clone(),
            likely_source: e.likely_source.clone(),
            expected: true,
            status: Status::NotLinked,
            accounts: vec![],
        })
        .collect();
    let mut others: Vec<InstitutionCoverage> = vec![];
    for f in facts.into_iter().filter(|f| !f.hidden) {
        let cov = evaluate_account(f, today);
        match match_expected(list, &cov.facts.institution, &cov.facts.name) {
            Some(i) => expected[i].accounts.push(cov),
            None => {
                let inst = cov.facts.institution.clone();
                match others.iter_mut().find(|o| o.name == inst) {
                    Some(o) => o.accounts.push(cov),
                    None => others.push(InstitutionCoverage {
                        name: inst,
                        purpose: String::new(),
                        likely_source: String::new(),
                        expected: false,
                        status: Status::NotLinked,
                        accounts: vec![cov],
                    }),
                }
            }
        }
    }
    let mut all = expected;
    all.extend(others);
    for i in &mut all {
        i.status = status_of(&i.accounts);
    }
    all
}

const FACTS_SQL: &str = "SELECT a.id, a.institution, coalesce(nullif(a.display_name, ''), a.source_name) AS name, a.account_type, a.hidden,
    CASE WHEN a.is_manual THEN 'manual / CSV' ELSE coalesce(c.provider, 'disconnected') END AS source,
    c.label AS connection_label, c.last_success_at,
    b.balance_cents, b.as_of_date AS balance_date,
    coalesce(t.n, 0) AS txn_count, t.first_txn, t.last_txn,
    coalesce(h.n, 0) AS holdings,
    coalesce(a.extra ? 'liability', false) AS has_loan_terms
  FROM accounts a
  LEFT JOIN connections c ON c.id = a.connection_id
  LEFT JOIN LATERAL (SELECT balance_cents, as_of_date FROM balance_snapshots WHERE account_id = a.id ORDER BY as_of_date DESC LIMIT 1) b ON true
  LEFT JOIN LATERAL (SELECT count(*) AS n, min(posted_date) AS first_txn, max(posted_date) AS last_txn FROM transactions WHERE account_id = a.id) t ON true
  LEFT JOIN LATERAL (SELECT count(*) AS n FROM holding_snapshots WHERE account_id = a.id
      AND as_of_date = (SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = a.id)) h ON true
  ORDER BY a.institution, a.display_order, a.created_at";

pub async fn load(db: &mut sqlx::PgConnection) -> sqlx::Result<Vec<AccountFacts>> {
    sqlx::query_as(FACTS_SQL).fetch_all(db).await
}

pub struct ConnectionLine {
    pub label: String,
    pub provider: String,
    pub last_sync: String,
    pub last_success: String,
    pub problems: Vec<String>,
}

#[derive(Template)]
#[template(path = "coverage.html")]
struct CoveragePage {
    l: Layout,
    institutions: Vec<InstitutionCoverage>,
    connections: Vec<ConnectionLine>,
    verified: usize,
    expected: usize,
}

impl CoveragePage {
    fn when(&self, t: &Option<DateTime<Utc>>) -> String {
        ui::time_label(*t, self.l.tz)
    }
}

pub async fn show(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let institutions = evaluate(&st.cfg.institutions, load(&mut conn).await?, ctx.today);
    let rows: Vec<(String, String, Option<DateTime<Utc>>, Option<DateTime<Utc>>, Value)> =
        sqlx::query_as("SELECT label, provider, last_sync_at, last_success_at, last_messages FROM connections ORDER BY created_at")
            .fetch_all(&mut *conn)
            .await?;
    let connections = rows
        .into_iter()
        .map(|(label, provider, sync, success, msgs)| ConnectionLine {
            label,
            provider,
            last_sync: ui::time_label(sync, ctx.tz),
            last_success: ui::time_label(success, ctx.tz),
            problems: msgs
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|m| {
                            let inst = m["institution"].as_str().map(|i| format!("{i}: ")).unwrap_or_default();
                            format!("{inst}{}", m["message"].as_str().unwrap_or(""))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect();
    let expected = institutions.iter().filter(|i| i.expected).count();
    let verified = institutions.iter().filter(|i| i.expected && i.status == Status::Verified).count();
    render(CoveragePage { l: ctx.layout("Coverage"), institutions, connections, verified, expected })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(institution: &str, name: &str, t: &str) -> AccountFacts {
        AccountFacts {
            id: Uuid::new_v4(),
            institution: institution.into(),
            name: name.into(),
            account_type: t.into(),
            hidden: false,
            source: "simplefin".into(),
            connection_label: None,
            last_success_at: None,
            balance_cents: Some(100),
            balance_date: Some(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()),
            txn_count: 3,
            first_txn: None,
            last_txn: None,
            holdings: 0,
            has_loan_terms: false,
        }
    }

    fn list() -> Vec<ExpectedInstitution> {
        crate::config::parse_institutions(
            "Big Broker | broker; Card Co | \\bcard ?co\\b, cardco; Sky Bank | | Savings; Loans | student loan, nelnet; Rival | rival",
        )
        .unwrap()
    }

    #[test]
    fn matches_institutions_by_name() {
        let l = list();
        let found = |inst: &str, name: &str| match_expected(&l, inst, name).map(|i| l[i].name.as_str());
        assert_eq!(found("Big Broker LLC", "Individual"), Some("Big Broker"));
        assert_eq!(found("CardCo", "Rewards"), Some("Card Co"));
        assert_eq!(found("SKY BANK", "High Yield Savings"), Some("Sky Bank"));
        assert_eq!(found("Manual", "Nelnet Direct Loan"), Some("Loans"), "a manual account named for it counts");
        assert_eq!(found("Other Bank", "Savings"), None);
        assert_eq!(found("Card Coalition", "x"), None, "patterns can use word boundaries");
    }

    #[test]
    fn statuses_reflect_what_actually_arrived() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let mut brokerage = facts("Big Broker", "Individual", "brokerage");
        brokerage.txn_count = 0;
        let mut card = facts("Card Co", "Rewards", "credit_card");
        card.txn_count = 0;
        let mut hysa = facts("Sky Bank", "High Yield Savings", "savings");
        hysa.txn_count = 0;
        let mut old = facts("Town Credit Union", "Checking", "checking");
        old.balance_date = Some(NaiveDate::from_ymd_opt(2026, 11, 1).unwrap());
        let mut loan = facts("Loan Servicer", "Student Loan", "loan");
        loan.txn_count = 0;
        let mut ira = facts("Big Broker", "Roth IRA", "retirement");
        ira.holdings = 4;
        let out = evaluate(&list(), vec![card, hysa, old, loan, ira, facts("Other Bank", "Savings", "savings")], today);
        let get = |n: &str| out.iter().find(|i| i.name == n).unwrap();
        assert_eq!(get("Card Co").status, Status::Partial, "card without transactions");
        assert_eq!(get("Town Credit Union").status, Status::Stale);
        assert_eq!(get("Sky Bank").status, Status::Verified, "a HYSA needs only a balance");
        assert_eq!(get("Loans").status, Status::Verified, "loans need only a balance");
        assert_eq!(get("Big Broker").status, Status::Verified);
        assert_eq!(get("Rival").status, Status::NotLinked);
        let other = get("Other Bank");
        assert!(!other.expected);
        assert_eq!(other.status, Status::Verified);
        let out = evaluate(&list(), vec![brokerage], today);
        assert_eq!(out.iter().find(|i| i.name == "Big Broker").unwrap().status, Status::Partial, "brokerage without holdings");
    }
}
