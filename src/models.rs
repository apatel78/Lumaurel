//! Rows the pages and logic share, with the small rules that belong to them.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::{casing, payees};

pub const ACCOUNT_TYPES: [&str; 9] = ["checking", "savings", "hysa", "credit_card", "brokerage", "retirement", "hsa", "loan", "other"];
pub const LIABILITIES: [&str; 2] = ["credit_card", "loan"];
/// Purchases in these accounts are not day-to-day spending by default.
pub const NOT_SPENDING: [&str; 3] = ["brokerage", "retirement", "loan"];
pub const INVESTMENT_TYPES: [&str; 3] = ["brokerage", "retirement", "hsa"];
pub const GROUP_ORDER: [&str; 6] = ["cash", "credit", "investments", "hsa", "loans", "other"];

pub fn type_label(t: &str) -> &'static str {
    match t {
        "checking" => "Checking",
        "savings" => "Savings",
        "hysa" => "HYSA",
        "credit_card" => "Credit card",
        "brokerage" => "Brokerage",
        "retirement" => "Retirement",
        "hsa" => "HSA",
        "loan" => "Loan",
        _ => "Other",
    }
}

pub fn group_of(t: &str) -> &'static str {
    match t {
        "checking" | "savings" | "hysa" => "cash",
        "credit_card" => "credit",
        "brokerage" | "retirement" => "investments",
        "hsa" => "hsa",
        "loan" => "loans",
        _ => "other",
    }
}

/// How a data source is shown: "simplefin" -> "SimpleFIN".
pub fn provider_label(p: &str) -> &'static str {
    match p {
        "simplefin" => "SimpleFIN",
        "plaid" => "Plaid",
        _ => "Other",
    }
}

pub fn group_label(g: &str) -> &'static str {
    match g {
        "cash" => "Cash",
        "credit" => "Credit cards",
        "investments" => "Investments",
        "hsa" => "HSA",
        "loans" => "Loans",
        _ => "Other",
    }
}

/// Balances keep the provider's sign (negative = owed); cards and loans show "amount owed".
pub fn display_balance(account_type: &str, stored_cents: i64) -> i64 {
    if LIABILITIES.contains(&account_type) { -stored_cents } else { stored_cents }
}

/// Best guess from the name and institution; you can change it and sync keeps your choice.
pub fn guess_account_type(name: &str, institution: &str, has_holdings: bool) -> &'static str {
    use regex::Regex;
    use std::sync::LazyLock;
    static HSA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bhsa\b|health ?equity|health savings").unwrap());
    static LOAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"edfinancial|nelnet|mohela|aidvantage|navient|great lakes|sallie mae|\bloan\b|mortgage|student").unwrap());
    static CARD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"credit card|\bcard\b|sapphire|freedom|slate|quicksilver|savor|venture|platinum|\bvisa\b|mastercard|\bamex\b|discover it|\bgold card\b|rewards").unwrap()
    });
    static RETIRE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(roth|ira|401 ?\(?k\)?|403 ?\(?b\)?|457|sep|retirement|pension)\b").unwrap());
    static CHECKING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"checking|spend(ing)?\b|debit").unwrap());
    static HYSA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"hysa|\bapy\b|high.?yield").unwrap());
    static SAVINGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"savings|money market|\bcash account\b|\bcash\b|vault").unwrap());
    static BROKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"brokerage|individual|invest|stocks?|crypto|automated|portfolio|joint|trust").unwrap());
    static CARD_BANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"capital one|discover|american express|\bciti\b|barclays|synchrony").unwrap());
    static NOT_CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"360|bank").unwrap());
    static BROKER_BANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"robinhood|schwab|fidelity|wealthfront|betterment|vanguard|e\*?trade|webull|merrill|interactive brokers|public\.com|coinbase|kraken|gemini").unwrap());
    static SAVINGS_BANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"tab bank|ally|marcus|cit bank|ufb|bread savings|amex savings").unwrap());
    let n = name.to_lowercase();
    let inst = institution.to_lowercase();
    let both = format!("{n} {inst}");
    if HSA.is_match(&both) {
        "hsa"
    } else if LOAN.is_match(&both) {
        "loan"
    } else if CARD.is_match(&n) {
        "credit_card"
    } else if RETIRE.is_match(&n) {
        "retirement"
    } else if CHECKING.is_match(&n) {
        "checking"
    } else if HYSA.is_match(&n) {
        "hysa"
    } else if SAVINGS.is_match(&n) {
        "savings"
    } else if has_holdings || BROKER.is_match(&n) {
        "brokerage"
    } else if CARD_BANKS.is_match(&inst) && !NOT_CARD.is_match(&n) {
        "credit_card"
    } else if BROKER_BANKS.is_match(&inst) {
        "brokerage"
    } else if SAVINGS_BANKS.is_match(&inst) {
        "savings"
    } else {
        "other"
    }
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Account {
    pub id: Uuid,
    pub connection_id: Option<Uuid>,
    pub institution: String,
    pub source_name: String,
    pub display_name: Option<String>,
    pub account_type: String,
    pub is_manual: bool,
    pub hidden: bool,
    pub include_in_spending: bool,
    pub last_new_data_at: Option<DateTime<Utc>>,
    pub balance_cents: Option<i64>,
    pub balance_date: Option<NaiveDate>,
    /// When its source last answered (either source, for one seen through two). A quiet account still counts as asked.
    pub last_pull_at: Option<DateTime<Utc>>,
    /// Set when this is a second copy of another account (see sync::dedupe); always hidden.
    pub duplicate_of: Option<Uuid>,
    /// "simplefin", "plaid", or None for manual accounts.
    pub provider: Option<String>,
    /// The source of its second copy, which carries it on when its own is gone.
    pub other_provider: Option<String>,
    /// You closed it: out of the lists and today's totals, still in its history.
    pub closed_on: Option<NaiveDate>,
}

const ACCOUNT_SELECT: &str = "SELECT a.id, a.connection_id, a.institution, a.source_name, a.display_name, a.account_type,
    a.is_manual, a.hidden, a.include_in_spending,
    greatest(a.last_new_data_at, (SELECT max(d.last_new_data_at) FROM accounts d WHERE d.duplicate_of = a.id)) AS last_new_data_at, l.balance_cents, l.as_of_date AS balance_date,
    -- One its source has stopped sending (you no longer share it) was last updated when it last came.
    greatest(CASE WHEN a.last_seen_at < c.last_success_at - interval '1 day' THEN a.last_seen_at ELSE c.last_success_at END,
      (SELECT max(CASE WHEN d.last_seen_at < dc.last_success_at - interval '1 day' THEN d.last_seen_at ELSE dc.last_success_at END)
       FROM accounts d JOIN connections dc ON dc.id = d.connection_id WHERE d.duplicate_of = a.id)) AS last_pull_at,
    a.duplicate_of, c.provider,
    (SELECT dc.provider FROM accounts d JOIN connections dc ON dc.id = d.connection_id WHERE d.duplicate_of = a.id LIMIT 1) AS other_provider, a.closed_on
  FROM accounts a
  LEFT JOIN connections c ON c.id = a.connection_id
  LEFT JOIN LATERAL (SELECT balance_cents, as_of_date FROM balance_snapshots b WHERE b.account_id = a.id
    ORDER BY as_of_date DESC LIMIT 1) l ON true";

/// An institution's own account name, made readable: some loan servicers send
/// "about loan 102 Direct Loan  Unsubsidized 102 Direct Loan  Unsubsidized".
pub fn tidy_name(raw: &str) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let rest = joined.strip_prefix("about loan ").or_else(|| joined.strip_prefix("About loan ")).unwrap_or(&joined);
    let mut words: Vec<&str> = rest.split(' ').collect();
    // The same words said twice in a row.
    if words.len() >= 2 && words.len().is_multiple_of(2) && words[..words.len() / 2] == words[words.len() / 2..] {
        words.truncate(words.len() / 2);
    }
    // A loan number up front reads better at the end.
    if words.len() > 1 && words[0].chars().all(|c| c.is_ascii_digit()) {
        let id = words.remove(0);
        words.push(id);
    }
    let out = words.join(" ");
    if out.is_empty() { raw.trim().to_string() } else { out }
}

/// A synced account with nothing newer than this many days is behind.
pub const STALE_DAYS: i64 = 3;

impl Account {
    pub fn name(&self) -> String {
        self.display_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
            // A name you typed stays as you typed it.
            if self.is_manual { self.source_name.clone() } else { tidy_name(&self.source_name) }
        })
    }
    pub fn type_label(&self) -> &'static str {
        type_label(&self.account_type)
    }
    pub fn group(&self) -> &'static str {
        group_of(&self.account_type)
    }
    pub fn investment(&self) -> bool {
        INVESTMENT_TYPES.contains(&self.account_type.as_str())
    }
    pub fn display_cents(&self) -> Option<i64> {
        self.balance_cents.map(|c| display_balance(&self.account_type, c))
    }
    pub fn stale(&self, now: impl crate::ui::Num<DateTime<Utc>>) -> bool {
        let now = now.get();
        // A bank its aggregator can't reach keeps coming back with the same old balance, and sometimes a stray
        // transaction, so the balance's own date counts too.
        let old = self.balance_date.is_some_and(|d| (now.date_naive() - d).num_days() > STALE_DAYS);
        !self.is_manual && (old || self.last_new_data_at.is_none_or(|t| now - t > Duration::days(STALE_DAYS)))
    }

    /// All accounts (with their newest balance), in display order. Not one still waiting for its first import to be confirmed.
    pub async fn all(db: &mut PgConnection) -> sqlx::Result<Vec<Account>> {
        sqlx::query_as(&format!("{ACCOUNT_SELECT} WHERE NOT a.pending_import ORDER BY a.display_order, a.created_at")).fetch_all(db).await
    }

    /// The accounts you have now: not hidden, not closed.
    pub async fn visible(db: &mut PgConnection) -> sqlx::Result<Vec<Account>> {
        Ok(Self::all(db).await?.into_iter().filter(|a| !a.hidden && a.closed_on.is_none()).collect())
    }

    pub async fn find(db: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Account>> {
        sqlx::query_as(&format!("{ACCOUNT_SELECT} WHERE a.id = $1")).bind(id).fetch_optional(db).await
    }
}

/// One line of loan terms from Plaid Liabilities, e.g. "4.99% interest · $212.50 minimum · Next due 2026-12-28".
pub fn loan_terms(l: &serde_json::Value) -> Option<String> {
    let mut parts = vec![];
    if let Some(r) = l["interest_rate_percent"].as_f64() {
        parts.push(format!("{r:.2}% interest"));
    }
    if let Some(c) = l["minimum_payment_cents"].as_i64() {
        parts.push(format!("{} minimum", crate::money::format(c)));
    }
    if let Some(d) = l["next_payment_due_date"].as_str() {
        parts.push(format!("Next due {d}"));
    }
    if let Some(s) = l["status"].as_str() {
        parts.push(crate::ui::capitalize(&s.replace('_', " ")));
    }
    if let Some(p) = l["repayment_plan"].as_str() {
        parts.push(crate::ui::capitalize(p));
    }
    if parts.is_empty() { None } else { Some(parts.join(" · ")) }
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Category {
    pub id: i64,
    pub key: Option<String>,
    pub name: String,
    pub kind: String,
    pub color: String,
    /// An emoji or symbol shown in place of the color dot.
    pub icon: Option<String>,
    pub archived: bool,
    pub sort_order: i32,
    /// The categories it's under. Its money counts in full in each of them.
    pub parent_ids: Vec<i64>,
}

/// What Category reads.
const CATEGORY_SELECT: &str = "SELECT id, key, name, kind, color, icon, archived, sort_order,
         ARRAY(SELECT p.parent_id FROM category_parents p JOIN categories x ON x.id = p.parent_id WHERE p.category_id = categories.id ORDER BY x.sort_order, x.name) AS parent_ids
  FROM categories";

impl Category {
    pub async fn all(db: &mut PgConnection) -> sqlx::Result<Vec<Category>> {
        sqlx::query_as(&format!("{CATEGORY_SELECT} ORDER BY CASE kind WHEN 'expense' THEN 0 WHEN 'income' THEN 1 ELSE 2 END, sort_order, name")).fetch_all(db).await
    }

    /// These categories and the ones under them.
    pub async fn with_children(db: &mut PgConnection, ids: &[i64]) -> sqlx::Result<Vec<i64>> {
        sqlx::query_scalar("SELECT unnest($1::bigint[]) UNION SELECT category_id FROM category_parents WHERE parent_id = ANY($1)").bind(ids).fetch_all(db).await
    }

    pub async fn find(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<Category>> {
        sqlx::query_as(&format!("{CATEGORY_SELECT} WHERE id = $1")).bind(id).fetch_optional(db).await
    }
}

/// One transaction as the lists show it.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct TxnRow {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_name: String,
    /// Where the account is held (Chase, Fidelity), so two accounts both called "Checking" can be told apart.
    pub account_institution: String,
    pub account_type: String,
    pub posted_date: NaiveDate,
    pub amount_cents: i64,
    pub description_raw: String,
    pub payee_normalized: String,
    pub pending: bool,
    pub category_id: Option<i64>,
    /// Other categories you filed it under too; its money counts only in category_id.
    pub also_category_ids: Vec<i64>,
    /// The rule that files this merchant under this category, if there is one.
    pub merchant_rule: Option<i64>,
    /// Where the merchant's rule files it, whatever this one's category is.
    pub merchant_rule_category: Option<i64>,
    pub category_locked: bool,
    pub kind: String,
    pub note: Option<String>,
    /// Left without a category on purpose (itself, or its whole merchant).
    pub ignored: bool,
    pub split_count: i64,
    /// Your name for this one transaction.
    pub display_name: Option<String>,
    /// Your name for every transaction from this merchant.
    pub alias: Option<String>,
    pub trip_id: Option<i64>,
    pub trip_name: Option<String>,
    /// You typed it in here (no bank or file sent it), so you can change or delete it.
    pub by_hand: bool,
    /// A fund's name and nothing else, beside a matching amount that shows it's a dividend or its reinvestment.
    pub repaid: bool,
}

pub const TXN_ROW_SELECT: &str = r"SELECT t.id, t.account_id, coalesce(a.display_name, a.source_name) AS account_name, a.institution AS account_institution, a.account_type, t.posted_date,
    t.amount_cents, t.description_raw, t.payee_normalized, t.pending, t.category_id, t.category_locked, t.kind, t.note,
    (t.review_ignored OR EXISTS (SELECT 1 FROM review_ignored_payees i WHERE i.payee_normalized = t.payee_normalized)) AS ignored,
    -- A split's lines say where it goes; the others come back if the split is taken off.
    CASE WHEN EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id) THEN '{}'::bigint[] ELSE array_remove(t.also_category_ids, t.category_id) END AS also_category_ids,
    (SELECT min(r.id) FROM category_rules r WHERE r.field = 'payee' AND r.match = 'equals' AND r.enabled AND r.pattern = t.payee_normalized AND r.set_category_id = t.category_id
       -- With the same other categories too (new ones don't get an archived one).
       AND array_remove(t.also_category_ids, t.category_id) <@ r.also_category_ids
       AND NOT EXISTS (SELECT 1 FROM categories c WHERE c.id = ANY(r.also_category_ids) AND NOT c.archived AND c.id <> ALL(t.also_category_ids))) AS merchant_rule,
    (SELECT r.set_category_id FROM category_rules r JOIN categories rc ON rc.id = r.set_category_id AND NOT rc.archived
      WHERE r.field = 'payee' AND r.match = 'equals' AND r.enabled AND r.pattern = t.payee_normalized ORDER BY r.priority, r.id LIMIT 1) AS merchant_rule_category,
    (SELECT count(*) FROM transaction_splits s WHERE s.transaction_id = t.id) AS split_count,
    t.display_name, al.display_name AS alias, t.trip_id, tr.name AS trip_name,
    t.source_txn_id LIKE 'by-hand:%' AS by_hand,
    -- The same fund, in and out by the same amount on one day: a dividend put straight back in. One that comes in on its
    -- own is taken for a dividend when it's about the size of an earlier one, not of a sale.
    (t.kind = 'investment' AND a.account_type IN ('brokerage', 'retirement', 'hsa') AND t.description_raw ~* '\y(ETF|FUND|INDEX)$' AND EXISTS (
      SELECT 1 FROM transactions p JOIN transactions q ON q.account_id = p.account_id AND q.posted_date = p.posted_date AND q.description_raw = p.description_raw AND q.amount_cents = -p.amount_cents
      WHERE p.account_id = t.account_id AND p.description_raw = t.description_raw AND p.amount_cents > 0
        AND CASE WHEN t.amount_cents > 0 THEN t.amount_cents <= 3 * p.amount_cents ELSE p.posted_date = t.posted_date AND q.amount_cents = t.amount_cents END)) AS repaid
  FROM transactions t JOIN accounts a ON a.id = t.account_id
  LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized
  LEFT JOIN trips tr ON tr.id = t.trip_id";

impl TxnRow {
    pub fn payee(&self) -> String {
        let p = &self.payee_normalized;
        if !self.investing() {
            return payees::display(p);
        }
        let mut tickers = casing::tickers(&self.description_raw);
        // A trade is often just the ticker.
        if p.len() <= 5 && p.chars().all(|c| c.is_ascii_alphabetic()) && p != "CASH" && p != "FEE" {
            tickers.insert(p.clone());
        }
        payees::display_with(p, &tickers)
    }
    fn investing(&self) -> bool {
        matches!(self.account_type.as_str(), "brokerage" | "retirement" | "hsa")
    }
    /// The bank's text in readable capitals.
    pub fn text(&self) -> String {
        casing::describe(&self.description_raw, self.investing())
    }
    /// Your name for it if you gave one, else what was traded and how ("VTI - Buy"), else the cleaned-up merchant,
    /// else the bank's text.
    pub fn title(&self) -> String {
        if let Some(n) = self.display_name.as_ref().or(self.alias.as_ref()) {
            return n.clone();
        }
        if self.investing() && !self.by_hand
            && let Some(t) = crate::investments::activity::title(&self.description_raw, &self.payee_normalized, &self.kind, self.amount_cents, self.repaid) {
                return t;
            }
        let p = self.payee();
        if p.is_empty() { self.text() } else { p }
    }

    pub async fn by_ids(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<Vec<TxnRow>> {
        sqlx::query_as(&format!("{TXN_ROW_SELECT} WHERE t.id = ANY($1)")).bind(ids).fetch_all(db).await
    }
}

/// A small key/value store (JSON values): history-download progress, the chosen investment period, setup bookkeeping.
pub mod settings {
    use super::*;

    pub async fn get(db: &mut PgConnection, key: &str) -> sqlx::Result<Option<Value>> {
        sqlx::query_scalar("SELECT value FROM app_settings WHERE key = $1").bind(key).fetch_optional(db).await
    }

    pub async fn set(db: &mut PgConnection, key: &str, value: &Value) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ($1, $2, now())
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .execute(db)
        .await?;
        Ok(())
    }
}

pub async fn last_sync_success(db: &mut PgConnection) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar("SELECT max(started_at) FROM sync_runs WHERE status IN ('ok', 'partial')").fetch_one(db).await
}

pub fn security_label(t: &str) -> &'static str {
    match t {
        "stock" => "Stock",
        "etf" => "ETF",
        "mutual_fund" => "Mutual fund",
        "bond" => "Bond",
        "cash" => "Cash",
        "crypto" => "Crypto",
        _ => "Other",
    }
}

pub fn guess_security_type(symbol: Option<&str>, name: &str) -> &'static str {
    use regex::Regex;
    use std::sync::LazyLock;
    const CRYPTO: [&str; 16] = ["BTC", "ETH", "SOL", "DOGE", "LTC", "ADA", "XRP", "AVAX", "SHIB", "USDC", "BCH", "DOT", "LINK", "MATIC", "XLM", "UNI"];
    const ETFS: [&str; 41] = [
        "VOO", "VTI", "SPY", "IVV", "QQQ", "QQQM", "VXUS", "VEA", "VWO", "BND", "BNDX", "AGG", "SCHD", "SCHB", "SCHX", "SCHF", "SCHG", "SCHA", "VT",
        "VUG", "VTV", "VGT", "VIG", "VYM", "ITOT", "IXUS", "IEFA", "IEMG", "IWM", "DIA", "GLD", "TLT", "SGOV", "BIL", "JEPI", "VNQ", "XLK", "ARKK",
        "SPLG", "VBR", "VO",
    ];
    const CASH: [&str; 9] = ["SPAXX", "FDRXX", "FZFXX", "SWVXX", "SNVXX", "VMFXX", "CASH", "CORE", "USD"];
    static CASH_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(MONEY MARKET|CASH|SWEEP|CORE POSITION)\b").unwrap());
    static CRYPTO_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(BITCOIN|ETHEREUM|CRYPTO)\b").unwrap());
    static ETF_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bETF\b").unwrap());
    static BOND_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(BOND|TREASURY|T-BILL|NOTE)\b").unwrap());
    static FUND_W: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bFUND\b").unwrap());
    static MF_SYM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[A-Z]{4}X\z").unwrap());
    static MF_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(FUND|INDEX|ADMIRAL|INSTL|TARGET|PORTFOLIO|POOL CL|COLLECTIVE|COMMINGLED|(LGE|LRG|LG|MID|SM|SML) CP)\b").unwrap());
    static STOCK_SYM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[A-Z.]{1,5}\z").unwrap());
    let sym = symbol.unwrap_or("").to_uppercase();
    // Plaid writes uninvested cash as "CUR:USD" ("U S Dollar").
    if sym.starts_with("CUR:") {
        return "cash";
    }
    let sym = sym.strip_suffix("-USD").unwrap_or(&sym).to_string();
    let n = name.to_uppercase();
    if CASH.contains(&sym.as_str()) || CASH_N.is_match(&n) || n == "U S DOLLAR" || n == "US DOLLAR" {
        "cash"
    } else if CRYPTO.contains(&sym.as_str()) || CRYPTO_N.is_match(&n) {
        "crypto"
    } else if ETFS.contains(&sym.as_str()) || ETF_N.is_match(&n) {
        "etf"
    } else if BOND_N.is_match(&n) && !FUND_W.is_match(&n) {
        "bond"
    } else if MF_SYM.is_match(&sym) || MF_N.is_match(&n) {
        "mutual_fund"
    } else if STOCK_SYM.is_match(&sym) {
        "stock"
    } else {
        "other"
    }
}

pub fn security_key(symbol: Option<&str>, name: &str) -> String {
    let sym = symbol.unwrap_or("").trim().to_uppercase();
    if sym.is_empty() { format!("name:{}", name.trim().to_lowercase()) } else { format!("sym:{sym}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messy_account_names_are_tidied() {
        assert_eq!(tidy_name("about loan 102 Direct Loan  Unsubsidized 102 Direct Loan  Unsubsidized"), "Direct Loan Unsubsidized 102");
        assert_eq!(tidy_name("about loan 101 Direct Loan Subsidized 101 Direct Loan Subsidized"), "Direct Loan Subsidized 101");
        assert_eq!(tidy_name("Checking (6105)"), "Checking (6105)");
        assert_eq!(tidy_name("Savings Savings"), "Savings");
        assert_eq!(tidy_name("  "), "");
    }

    #[test]
    fn guesses_account_and_security_types() {
        assert_eq!(guess_account_type("Discover it Card", "Discover", false), "credit_card");
        assert_eq!(guess_account_type("Vanguard 401(k)", "Vanguard", true), "retirement");
        assert_eq!(guess_account_type("Marcus High Yield Savings", "Marcus", false), "hysa");
        assert_eq!(guess_account_type("Direct Loan", "Nelnet", false), "loan");
        assert_eq!(guess_account_type("Robinhood Individual", "Robinhood", true), "brokerage");
        assert_eq!(guess_account_type("BTC Wallet", "Kraken", false), "brokerage");
        assert_eq!(guess_account_type("Individual 3.80% APY (6104)", "Wealthfront", false), "hysa");
        assert_eq!(guess_account_type("Premier", "Barclays", false), "credit_card", "a card bank's account without a type word");
        assert_eq!(guess_security_type(Some("FXAIX"), "Fidelity 500 Index Fund"), "mutual_fund");
        assert_eq!(guess_security_type(Some("BTC"), "Bitcoin"), "crypto");
        assert_eq!(guess_security_type(None, "Cash & Cash Investments"), "cash");
        assert_eq!(guess_security_type(Some("AAPL"), "Apple Inc"), "stock");
        for (id, name) in [("ON6O", "SS S&P 500 INDEX I"), ("7530", "FID GR CO POOL CL S"), ("LSV.LGE.CP.VALUE.EQ", "Lsv Lge Cp Value Eq")] {
            assert_eq!(guess_security_type(Some(id), name), "mutual_fund", "a workplace plan's fund: {name}");
        }
        assert_eq!(guess_security_type(Some("POOL"), "Pool Corp"), "stock");
        assert_eq!(guess_security_type(Some("GOOG"), "Alphabet Inc CL C"), "stock");
        assert_eq!(guess_security_type(Some("CUR:USD"), "U S Dollar"), "cash", "Plaid's uninvested cash");
    }
}
