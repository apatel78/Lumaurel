//! Finds the same real account arriving through two sources (Robinhood through
//! both SimpleFIN and Plaid, say, or a manual account you later connect) and
//! makes sure only one copy counts.
//!
//! Two accounts can only be the same when they come from different sources, are
//! at the same institution ("Fidelity" and "Fidelity Investments" count) and are
//! compatible kinds of account. Then the evidence, strongest first:
//!
//! - **Strong**: the same last four digits (from the provider's mask or the name),
//!   the same positions in the same quantities, or many of the same transactions.
//! - **Name**: the same name once the institution and digits are taken out
//!   ("Robinhood Roth IRA (6108)" and "Robinhood Roth IRA").
//! - **Balance**: about the same non-zero balance (providers update at different
//!   times, so within a few percent), for when a provider gives a generic name
//!   like "Investment".
//!
//! Some evidence rules a pair out whatever else agrees: different last four
//! digits, or positions that have nothing in common.
//!
//! A pair is linked only when each is the other's single best match: if a second
//! account matches either side just as well, it's ambiguous and left alone.
//!
//! The copy you had first is kept (unless only the newer one still syncs or has
//! holdings), so linking a second source adds to an account and never replaces it. The other gets `duplicate_of` and is hidden; the database refuses to
//! show a duplicate (see migration 0006), so it can't come back into a total.
//!
//! Which copy counts is settled once (or by you, with "count this copy instead");
//! rather than flipping later, `merge` pools the hidden copy's data into it:
//! transactions only it has, balance history, cost basis, and (read side, in
//! `investments::report::holdings`) its holdings when the counted copy has none.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use regex::Regex;
use sqlx::{Connection, PgConnection};
use std::sync::LazyLock;
use uuid::Uuid;

use super::txn_ingest::PENDING_MATCH_DAYS;
use crate::models::{group_of, settings};

#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub id: Uuid,
    pub connection_id: Option<Uuid>,
    /// The bank login it came through, when one connection (SimpleFIN) has several.
    pub login: Option<String>,
    pub is_manual: bool,
    pub institution: String,
    pub source_name: String,
    pub account_type: String,
    pub mask: Option<String>,
    /// How many holding rows and transactions it has (decides which copy is kept).
    pub holdings: i64,
    pub txns: i64,
    pub created_at: DateTime<Utc>,
    /// Latest balance.
    pub balance: Option<i64>,
    /// Latest positions: symbol and quantity (cash left out, since providers name it differently).
    pub positions: Vec<(String, f64)>,
    /// Recent settled transactions: date and amount.
    pub recent: Vec<(NaiveDate, i64)>,
}

/// How sure we are that two accounts are one. Ordered weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Evidence {
    Balance,
    Name,
    Strong,
}

static DIGITS_IN_PARENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((?:[^)]*?)(\d{4})\)").unwrap());
static STARRED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:\*|x|…|\.\.\.|·|•|#|-|ending in\s)+\s?(\d{4,})\b").unwrap());
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\*xX…]*\d+").unwrap());
static PLAN_NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(401|403|457)\s*\(?\s*([kb])\s*\)?|\b(529)\b").unwrap());

/// Lowercase words, with the punctuation inside names ("U.S.", "E*TRADE", "Card®") dropped first.
fn words(s: &str) -> Vec<String> {
    let s: String = s.chars().filter(|c| !matches!(c, '.' | '*' | '\'' | '’' | '®' | '™')).collect();
    s.replace('&', " and ").split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Words with multi-word names joined into one ("bank of america" -> "bankofamerica").
fn joined(words: Vec<String>, phrases: &[(&str, &str)]) -> Vec<String> {
    let mut s = format!(" {} ", words.join(" "));
    for (from, to) in phrases {
        s = s.replace(&format!(" {from} "), &format!(" {to} "));
    }
    s.split_whitespace().map(String::from).collect()
}

/// The last four digits of the account number, from the provider's mask or the name
/// ("Checking (6105)", "Card **6109", "Visa ...1234", "Platinum (-41007)", "ending in 1234").
pub fn last4(name: &str, mask: Option<&str>) -> Option<String> {
    if let Some(m) = mask.map(str::trim)
        && m.len() >= 4
        && m.chars().all(|c| c.is_ascii_digit())
    {
        return Some(m[m.len() - 4..].to_string());
    }
    let found = DIGITS_IN_PARENS.captures_iter(name).last().or_else(|| STARRED.captures_iter(name).last())?;
    let d = &found[1];
    Some(d[d.len() - 4..].to_string())
}

/// Words in account names that say nothing about which account it is.
const NAME_FILLER: [&str; 4] = ["account", "acct", "the", "my"];
/// Account names that mean the same thing.
const NAME_PHRASES: [(&str, &str); 5] = [
    ("health savings account", "hsa"),
    ("health savings", "hsa"),
    ("individual retirement account", "ira"),
    ("certificate of deposit", "cd"),
    ("money market", "moneymarket"),
];

/// The name's words without the institution, numbers and filler:
/// "Robinhood Credit Card **6109 (6109)" at Robinhood -> "credit card".
fn name_words(institution: &str, name: &str) -> Vec<String> {
    // Plan numbers name the kind of account, so keep them as words: "401(k)" -> "plan401k".
    let name = PLAN_NUMBERS.replace_all(name, |c: &regex::Captures| match c.get(3) {
        Some(_) => " planfivetwonine ".to_string(),
        None => format!(" plan{}{} ", match &c[1] { "401" => "fourohone", "403" => "fourohthree", _ => "fourfiftyseven" }, c[2].to_lowercase()),
    });
    let mut inst = words(institution);
    inst.extend(institution_words(institution));
    joined(words(&NUMBERS.replace_all(&name, " ")), &NAME_PHRASES)
        .into_iter()
        .filter(|w| !inst.contains(w) && !NAME_FILLER.contains(&w.as_str()))
        .collect()
}

/// Words that say what kind of company it is rather than which one.
const INSTITUTION_FILLER: [&str; 47] = [
    "the", "of", "by", "and", "from", "at", "bank", "banks", "banking", "investments", "investment", "invest", "investing", "financial", "finance",
    "credit", "card", "cards", "usa", "na", "inc", "corp", "corporation", "co", "company", "group", "services", "service", "online", "direct",
    "loan", "loans", "servicing", "lending", "mortgage", "llc", "ltd", "securities", "brokerage", "wealth", "management", "markets", "national",
    "association", "fcu", "cu", "account",
];
/// Words too common to say which institution it is on their own ("One", "First", "Citizens").
const GENERIC: [&str; 34] = [
    "first", "american", "america", "savings", "federal", "union", "trust", "community", "state", "citizens", "city", "peoples", "united", "home",
    "security", "capital", "one", "central", "west", "east", "north", "south", "pacific", "mutual", "county", "valley", "commerce", "farmers",
    "merchants", "liberty", "premier", "members", "health", "us",
];
/// Names providers spell differently for the same company.
const INSTITUTION_PHRASES: [(&str, &str); 25] = [
    ("bank of america", "bankofamerica"),
    ("bofa", "bankofamerica"),
    ("boa", "bankofamerica"),
    ("american express", "amex"),
    ("jpmorgan chase", "chase"),
    ("jp morgan chase", "chase"),
    ("charles schwab", "schwab"),
    ("wells fargo", "wellsfargo"),
    ("capital one", "capitalone"),
    ("goldman sachs", "goldmansachs"),
    ("navy federal", "navyfederal"),
    ("us bank", "usbank"),
    ("citibank", "citi"),
    ("citigroup", "citi"),
    ("t rowe price", "troweprice"),
    ("morgan stanley", "morganstanley"),
    ("merrill lynch", "merrill"),
    ("merrill edge", "merrill"),
    ("e trade", "etrade"),
    ("td ameritrade", "tdameritrade"),
    ("td bank", "tdbank"),
    ("fidelity netbenefits", "fidelity"),
    ("health equity", "healthequity"),
    ("fifth third", "fifththird"),
    ("credit union", "cu"),
];

/// Whether a bank transaction's text names this institution ("WEALTHFRONT EDI PYMNTS", "CHASE CREDIT CRD AUTOPAY").
pub(crate) fn names_institution(text: &str, institution: &str) -> bool {
    let inst = institution_words(institution);
    let said = joined(words(text), &INSTITUTION_PHRASES);
    // A word that names no one ("First", "Bank") isn't enough.
    inst.iter().any(|w| w.len() >= 3 && !GENERIC.contains(&w.as_str()) && !INSTITUTION_FILLER.contains(&w.as_str()) && said.contains(w))
}

fn institution_words(s: &str) -> Vec<String> {
    let all = joined(words(s), &INSTITUTION_PHRASES);
    let core: Vec<String> = all.iter().filter(|w| !INSTITUTION_FILLER.contains(&w.as_str())).cloned().collect();
    if core.is_empty() { all } else { core }
}

/// "Robinhood" and "Robinhood Markets", "Fidelity" and "Fidelity Investments", "Amex" and
/// "American Express", "U.S. Bank" and "US Bank" are the same institution; "Chase" and
/// "Capital One", or "Capital One" and "Credit One Bank", aren't.
pub fn same_institution(a: &str, b: &str) -> bool {
    let (a, b) = (institution_words(a), institution_words(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b || a.concat() == b.concat() {
        return true;
    }
    // One name inside the other ("Marcus" in "Marcus by Goldman Sachs"), if it's specific enough.
    let (short, long) = if a.len() < b.len() { (&a, &b) } else { (&b, &a) };
    long.windows(short.len()).any(|w| w == short.as_slice()) && (short.len() >= 2 || (short[0].len() >= 3 && !GENERIC.contains(&short[0].as_str())))
}

/// Whether the two kinds of account could be one account typed differently by two
/// providers (an HSA's investments shown as "brokerage", say).
pub(super) fn compatible(a: &str, b: &str) -> bool {
    let (a, b) = (group_of(a), group_of(b));
    a == b || a == "other" || b == "other" || matches!((a, b), ("hsa", "investments" | "cash") | ("investments" | "cash", "hsa"))
}

/// Share of the smaller side's positions the other holds in the same quantity.
fn positions_overlap(a: &[(String, f64)], b: &[(String, f64)]) -> Option<f64> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let same = a
        .iter()
        .filter(|(s, q)| b.iter().any(|(s2, q2)| s.eq_ignore_ascii_case(s2) && (q - q2).abs() <= (q.abs().max(q2.abs()) * 0.005).max(1e-6)))
        .count();
    Some(same as f64 / a.len().min(b.len()) as f64)
}

/// How many of the smaller side's transactions the other has too (same amount, within 3 days).
fn shared_transactions(a: &[(NaiveDate, i64)], b: &[(NaiveDate, i64)]) -> (usize, usize) {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut used = vec![false; big.len()];
    let mut n = 0;
    for (d, amt) in small {
        if let Some(i) = big.iter().enumerate().position(|(i, (d2, a2))| !used[i] && a2 == amt && (*d - *d2).num_days().abs() <= 3) {
            used[i] = true;
            n += 1;
        }
    }
    (n, small.len())
}

/// How far apart two balances are, if they're about the same: within 5% for investments
/// (prices move between the providers' updates), 2% otherwise, never closer than $25.
/// Zero and tiny balances say nothing.
fn balance_gap(a: &Candidate, b: &Candidate) -> Option<i64> {
    let (x, y) = (a.balance?, b.balance?);
    if x.abs() < 100 || y.abs() < 100 || x.signum() != y.signum() {
        return None;
    }
    let investing = |t: &str| matches!(group_of(t), "investments" | "hsa");
    let share = if investing(&a.account_type) || investing(&b.account_type) { 0.05 } else { 0.02 };
    let gap = (x - y).abs();
    (gap as f64 <= (x.abs().max(y.abs()) as f64 * share).max(2500.0)).then_some(gap)
}

/// Both balances known and saying the same thing: about equal, or both about zero.
fn balances_agree(a: &Candidate, b: &Candidate) -> bool {
    balance_gap(a, b).is_some() || matches!((a.balance, b.balance), (Some(x), Some(y)) if x.abs() < 100 && y.abs() < 100)
}

/// Both balances known and clearly different: more than 25% and $100 apart (crypto and stock
/// prices move a lot between two providers' updates, but not that much).
fn balances_disagree(a: &Candidate, b: &Candidate) -> bool {
    let (Some(x), Some(y)) = (a.balance, b.balance) else { return false };
    let gap = (x - y).abs();
    gap > 10_000 && gap as f64 > x.abs().max(y.abs()) as f64 * 0.25
}

/// How strongly two accounts look like one real account, if at all (see the module comment).
pub fn evidence(a: &Candidate, b: &Candidate) -> Option<Evidence> {
    let different_source = (a.is_manual != b.is_manual) || (!a.is_manual && a.connection_id != b.connection_id);
    // The same bank linked twice in one SimpleFIN sends its accounts twice.
    let two_logins = !different_source && !a.is_manual && a.login.is_some() && b.login.is_some() && a.login != b.login;
    if a.id == b.id || !(different_source || two_logins) || !same_institution(&a.institution, &b.institution) {
        return None;
    }
    let digits_match = match (last4(&a.source_name, a.mask.as_deref()), last4(&b.source_name, b.mask.as_deref())) {
        (Some(x), Some(y)) if x != y => return None,
        (Some(_), Some(_)) => true,
        _ => false,
    };
    // A brokerage's cash account is "savings" to one provider and "brokerage" to another;
    // the same digits and balance are enough to see past that.
    let cash_or_investing = |t: &str| matches!(group_of(t), "cash" | "investments");
    let retyped = digits_match && cash_or_investing(&a.account_type) && cash_or_investing(&b.account_type) && balances_agree(a, b);
    if !compatible(&a.account_type, &b.account_type) && !retyped {
        return None;
    }
    let overlap = positions_overlap(&a.positions, &b.positions);
    if overlap.is_some_and(|o| o < 0.25) && a.positions.len().min(b.positions.len()) >= 2 {
        return None;
    }
    let (shared, of) = shared_transactions(&a.recent, &b.recent);
    if two_logins {
        // One source, so surer signs are needed: the same digits, and the same activity or balance.
        let alike = (shared >= 3 && shared * 2 >= of) || balances_agree(a, b);
        return (digits_match && compatible(&a.account_type, &b.account_type) && alike).then_some(Evidence::Strong);
    }
    if digits_match || overlap.is_some_and(|o| o >= 0.6) || (shared >= 3 && shared * 2 >= of) {
        return Some(Evidence::Strong);
    }
    // Two synced copies report today's balance, so balances far apart mean two accounts, whatever
    // the names say. (A manual balance can be months old, so it doesn't count against a match.)
    if !a.is_manual && !b.is_manual && balances_disagree(a, b) {
        return None;
    }
    // Both have a run of transactions over the same weeks and not one in common: two accounts.
    if shared == 0 && busy_together(&a.recent, &b.recent) {
        return None;
    }
    let (x, y) = (name_words(&a.institution, &a.source_name), name_words(&b.institution, &b.source_name));
    let (short, long) = if x.len() <= y.len() { (&x, &y) } else { (&y, &x) };
    // The same name, or one name inside the other ("401(k)" and "ACME 401(K) Plan") with the same balance.
    if !short.is_empty() && (x == y || (short.iter().all(|w| long.contains(w)) && balances_agree(a, b))) {
        return Some(Evidence::Name);
    }
    // "Total Checking" and "College Checking" with about the same balance are more likely two accounts: `suggestions`
    // asks about those. A name that only says what kind of account it is ("Investment") gives nothing to go against.
    if named_apart(&x, &y) {
        return None;
    }
    balance_gap(a, b).map(|_| Evidence::Balance)
}

/// Words that say what kind of account it is, not which one.
const KIND_WORDS: [&str; 34] = [
    "checking", "savings", "saving", "cash", "card", "credit", "visa", "mastercard", "brokerage", "investment", "investments", "individual", "joint", "roth",
    "traditional", "ira", "hsa", "retirement", "plan", "loan", "student", "auto", "mortgage", "crypto", "cd", "moneymarket", "management", "tod", "high", "yield",
    "deposit", "acct", "spending", "interest",
];

/// Each name has a word of its own that the other doesn't, beyond the kind of account.
fn named_apart(a: &[String], b: &[String]) -> bool {
    let own = |x: &[String]| -> Vec<String> { x.iter().filter(|w| !KIND_WORDS.contains(&w.as_str())).cloned().collect() };
    let (a, b) = (own(a), own(b));
    !a.is_empty() && !b.is_empty() && !a.iter().any(|w| b.contains(w))
}

/// Whether both have five or more transactions in the stretch of days the two cover together.
fn busy_together(a: &[(NaiveDate, i64)], b: &[(NaiveDate, i64)]) -> bool {
    let span = |x: &[(NaiveDate, i64)]| Some((x.iter().map(|t| t.0).min()?, x.iter().map(|t| t.0).max()?));
    let (Some((a0, a1)), Some((b0, b1))) = (span(a), span(b)) else { return false };
    let (from, to) = (a0.max(b0), a1.min(b1));
    let n = |x: &[(NaiveDate, i64)]| x.iter().filter(|t| t.0 >= from && t.0 <= to).count();
    n(a) >= 5 && n(b) >= 5
}

/// Why two accounts might be one, when that isn't sure enough to combine them without asking.
fn maybe_same(a: &Candidate, b: &Candidate) -> Option<(i64, &'static str)> {
    let different_source = (a.is_manual != b.is_manual) || (!a.is_manual && a.connection_id != b.connection_id);
    let digits = (last4(&a.source_name, a.mask.as_deref()), last4(&b.source_name, b.mask.as_deref()));
    if a.id == b.id || !different_source || !compatible(&a.account_type, &b.account_type) || matches!(&digits, (Some(x), Some(y)) if x != y) {
        return None;
    }
    let (shared, of) = shared_transactions(&a.recent, &b.recent);
    if shared >= 5 && shared * 10 >= of * 8 {
        return Some((shared as i64, "Nearly all their recent transactions are the same"));
    }
    let same_bank = same_institution(&a.institution, &b.institution);
    if same_bank && !(shared == 0 && busy_together(&a.recent, &b.recent)) && balance_gap(a, b).is_some() {
        return Some((0, "About the same balance at the same bank"));
    }
    None
}

/// Two accounts that look like one, for you to decide: (id, id, why).
pub async fn suggestions(db: &mut PgConnection) -> sqlx::Result<Vec<(Uuid, Uuid, &'static str)>> {
    let all = candidates(&mut *db).await?;
    let no: Vec<String> = sqlx::query_scalar("SELECT jsonb_array_elements_text(value) FROM app_settings WHERE key = $1").bind(NOT_SAME).fetch_all(&mut *db).await?;
    let mut found = vec![];
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            if let Some((score, why)) = maybe_same(a, b).filter(|_| !no.contains(&pair_key(a.id, b.id))) {
                let (dup, kept) = if keep_first(a, b) { (b, a) } else { (a, b) };
                found.push((score, kept.id, dup.id, why));
            }
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    // Each account is asked about once at a time.
    let mut used = HashSet::new();
    Ok(found.into_iter().filter(|(_, k, d, _)| !used.contains(k) && !used.contains(d) && used.insert(*k) && used.insert(*d)).map(|(_, k, d, why)| (k, d, why)).collect())
}

/// Pairs you said are different accounts.
const NOT_SAME: &str = "not_same_accounts";

fn pair_key(a: Uuid, b: Uuid) -> String {
    let (a, b) = if a < b { (a, b) } else { (b, a) };
    format!("{a}:{b}")
}

/// "They're different accounts": this pair isn't asked about again.
pub async fn not_same(db: &mut PgConnection, a: Uuid, b: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO app_settings (key, value) VALUES ($1, jsonb_build_array($2::text))
         ON CONFLICT (key) DO UPDATE SET value = CASE WHEN app_settings.value ? $2 THEN app_settings.value ELSE app_settings.value || to_jsonb($2::text) END, updated_at = now()",
    )
    .bind(NOT_SAME)
    .bind(pair_key(a, b))
    .execute(db)
    .await?;
    Ok(())
}

/// Whether two accounts are the same real account, on any evidence.
pub fn same_account(a: &Candidate, b: &Candidate) -> bool {
    evidence(a, b).is_some()
}

/// Which of two copies to keep: synced over manual, still connected, has holdings, then the one you had first. How many
/// transactions each has doesn't matter: `merge` gives the kept one whatever it lacks.
fn keep_first(a: &Candidate, b: &Candidate) -> bool {
    let rank = |c: &Candidate| (!c.is_manual, c.connection_id.is_some(), c.holdings > 0, std::cmp::Reverse(c.created_at), c.txns);
    rank(a) >= rank(b)
}

/// Pairs (duplicate, kept) among the candidates. Each round links accounts that are each
/// other's single best match; the kept copy stays in, so a third copy (a manual account,
/// say) can pair with it next round.
pub fn find(candidates: &[Candidate]) -> Vec<(Uuid, Uuid)> {
    let n = candidates.len();
    let mut ev = vec![vec![None; n]; n];
    for i in 0..n {
        for j in i + 1..n {
            let e = evidence(&candidates[i], &candidates[j]);
            ev[i][j] = e;
            ev[j][i] = e;
        }
    }
    // The copies each account already stands for. One source rarely sends the same account twice, so an account only
    // absorbs a second copy from a source it already has when those two copies match each other (two logins at one bank).
    // Manual accounts count as one source: two of them are two accounts you added.
    let source = |i: usize| (candidates[i].is_manual, candidates[i].connection_id.filter(|_| !candidates[i].is_manual));
    let clash = |a: &[usize], b: &[usize]| a.iter().any(|&x| b.iter().any(|&y| source(x) == source(y) && ev[x][y].is_none()));
    let mut copies: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    let mut gone = vec![false; n];
    let mut out = vec![];
    loop {
        let best = |i: usize| -> Option<usize> {
            let ms: Vec<(usize, Evidence)> = (0..n)
                .filter(|&j| !gone[j] && j != i && !clash(&copies[i], &copies[j]))
                .filter_map(|j| ev[i][j].map(|e| (j, e)))
                .collect();
            let top = ms.iter().map(|m| m.1).max()?;
            let tier: Vec<usize> = ms.iter().filter(|m| m.1 == top).map(|m| m.0).collect();
            // Among equals, the same kind of account wins...
            let group = group_of(&candidates[i].account_type);
            let same: Vec<usize> = tier.iter().copied().filter(|&j| group_of(&candidates[j].account_type) == group).collect();
            let tier = if same.is_empty() { tier } else { same };
            if tier.len() == 1 {
                return Some(tier[0]);
            }
            // ...then the one whose balance is clearly the closest.
            let mut gaps: Vec<(i64, usize)> = tier.iter().filter_map(|&j| balance_gap(&candidates[i], &candidates[j]).map(|g| (g, j))).collect();
            gaps.sort();
            match gaps.as_slice() {
                [(_, j)] => Some(*j),
                [(g0, j), (g1, _), ..] if g0 * 4 < *g1 && g1 - g0 >= 2500 => Some(*j),
                _ => None,
            }
        };
        let bests: Vec<Option<usize>> = (0..n).map(|i| if gone[i] { None } else { best(i) }).collect();
        let mut linked = false;
        for (i, b) in bests.iter().enumerate() {
            let Some(j) = *b else { continue };
            if j < i || bests[j] != Some(i) {
                continue;
            }
            let (a, b) = (&candidates[i], &candidates[j]);
            let (dup, kept) = if keep_first(a, b) { (j, i) } else { (i, j) };
            out.push((candidates[dup].id, candidates[kept].id));
            let moved = std::mem::take(&mut copies[dup]);
            copies[kept].extend(moved);
            gone[dup] = true;
            linked = true;
        }
        if linked {
            continue;
        }
        // No clear pairs left. The same account from three or more sources ties with itself
        // (each copy matches the others equally); when every copy matches every other one by
        // name or better and they're all from different sources, they're one account.
        let ok = |x: usize, y: usize| ev[x][y].is_some_and(|e| e >= Evidence::Name) && !clash(&copies[x], &copies[y]);
        let group = (0..n).filter(|&i| !gone[i]).find_map(|i| {
            let top = (0..n).filter(|&j| !gone[j]).filter_map(|j| ev[i][j]).max()?;
            let mut g: Vec<usize> = (0..n).filter(|&j| !gone[j] && ev[i][j] == Some(top)).collect();
            g.push(i);
            // Each member's own best matches are all inside the group, so nothing is pulled out of a better pairing.
            let contained = |x: usize| {
                let best = (0..n).filter(|&j| !gone[j]).filter_map(|j| ev[x][j]).max();
                (0..n).filter(|&j| !gone[j] && ev[x][j].is_some() && ev[x][j] == best).all(|j| g.contains(&j))
            };
            (top >= Evidence::Name && g.len() >= 3 && g.iter().all(|&x| contained(x) && g.iter().all(|&y| x == y || ok(x, y)))).then_some(g)
        });
        let Some(g) = group else { return out };
        let kept = g.iter().copied().reduce(|a, b| if keep_first(&candidates[a], &candidates[b]) { a } else { b }).unwrap();
        for d in g.into_iter().filter(|&d| d != kept) {
            out.push((candidates[d].id, candidates[kept].id));
            let moved = std::mem::take(&mut copies[d]);
            copies[kept].extend(moved);
            gone[d] = true;
        }
    }
}

/// Every account that could still be linked, with what's needed to compare them.
/// Accounts you hid, already-linked duplicates and ones you marked "not a duplicate" are left out.
async fn candidates(db: &mut PgConnection) -> sqlx::Result<Vec<Candidate>> {
    type Row = (Uuid, Option<Uuid>, bool, String, String, String, Option<String>, i64, i64, DateTime<Utc>, Option<i64>, Option<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.id, a.connection_id, a.is_manual, a.institution, a.source_name, a.account_type, a.extra->>'mask',
           (SELECT count(*) FROM holding_snapshots h WHERE h.account_id = a.id),
           (SELECT count(*) FROM transactions t WHERE t.account_id = a.id), a.created_at,
           (SELECT b.balance_cents FROM balance_snapshots b WHERE b.account_id = a.id ORDER BY b.as_of_date DESC LIMIT 1), a.source_conn_id
         FROM accounts a WHERE NOT a.hidden AND a.duplicate_of IS NULL AND NOT a.not_duplicate AND NOT a.pending_import",
    )
    .fetch_all(&mut *db)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let mut positions: HashMap<Uuid, Vec<(String, f64)>> = HashMap::new();
    let held: Vec<(Uuid, String, f64)> = sqlx::query_as(
        "SELECT h.account_id, upper(s.symbol), h.quantity::float8 FROM holding_snapshots h JOIN securities s ON s.id = h.security_id
         WHERE h.account_id = ANY($1) AND s.symbol IS NOT NULL AND s.symbol NOT LIKE 'CUR:%' AND s.security_type <> 'cash'
           AND h.as_of_date = (SELECT max(as_of_date) FROM holding_snapshots l WHERE l.account_id = h.account_id)",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    for (id, sym, q) in held {
        positions.entry(id).or_default().push((sym, q));
    }
    let mut recent: HashMap<Uuid, Vec<(NaiveDate, i64)>> = HashMap::new();
    let txns: Vec<(Uuid, NaiveDate, i64)> = sqlx::query_as(
        "SELECT account_id, posted_date, amount_cents FROM transactions
         WHERE account_id = ANY($1) AND NOT pending AND amount_cents <> 0 AND posted_date > current_date - 90",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    for (id, d, amt) in txns {
        recent.entry(id).or_default().push((d, amt));
    }
    Ok(rows
        .into_iter()
        .map(|(id, connection_id, is_manual, institution, source_name, account_type, mask, holdings, txns, created_at, balance, login)| Candidate {
            id,
            connection_id,
            login,
            is_manual,
            institution,
            source_name,
            account_type,
            mask,
            holdings,
            txns,
            created_at,
            balance,
            positions: positions.remove(&id).unwrap_or_default(),
            recent: recent.remove(&id).unwrap_or_default(),
        })
        .collect())
}

/// Puts back accounts a newer copy had replaced, listed once by migration 0028.
async fn restore_first_copies(db: &mut PgConnection) -> sqlx::Result<()> {
    let ids: Option<sqlx::types::Json<Vec<Uuid>>> = sqlx::query_scalar("SELECT value FROM app_settings WHERE key = 'dedupe_restore'").fetch_optional(&mut *db).await?;
    let Some(ids) = ids else { return Ok(()) };
    for id in ids.0 {
        swap(&mut *db, id).await?;
    }
    sqlx::query("DELETE FROM app_settings WHERE key = 'dedupe_restore'").execute(&mut *db).await?;
    Ok(())
}

/// What can be tied to one account, and by which column.
const POINTS_AT_ACCOUNT: [(&str, &str); 3] = [("category_rules", "account_id"), ("recurring", "interest_account_id"), ("recurring", "loan_account_id")];

fn lent_key(from: Uuid, to: Uuid) -> String {
    format!("lent:{from}:{to}")
}

/// Takes the name and terms `to` got from `from` back off it, unless you've changed them since.
async fn give_back_settings(db: &mut PgConnection, from: Uuid, to: Uuid) -> sqlx::Result<()> {
    let key = lent_key(from, to);
    let Some(lent) = settings::get(&mut *db, &key).await? else { return Ok(()) };
    sqlx::query(
        "UPDATE accounts SET display_name = nullif(display_name, $2->>'name'), interest_rate_bps = nullif(interest_rate_bps, ($2->>'rate')::int),
           monthly_payment_cents = nullif(monthly_payment_cents, ($2->>'payment')::bigint),
           type_locked = type_locked AND ($2->>'type' IS NULL OR account_type <> $2->>'type'),
           account_type = CASE WHEN account_type = $2->>'type' THEN $2->>'own_type' ELSE account_type END
         WHERE id = $1",
    )
    .bind(to)
    .bind(&lent)
    .execute(&mut *db)
    .await?;
    // The rules and recurring items that came along go back with it.
    for (table, column) in POINTS_AT_ACCOUNT {
        sqlx::query(&format!(
            "UPDATE {table} SET {column} = $1 WHERE {column} = $2 AND to_jsonb(id) <@ coalesce($3->'{table}.{column}', '[]')
               AND NOT EXISTS (SELECT 1 FROM {table} x WHERE '{table}' = 'recurring' AND x.{column} = $1)"
        ))
        .bind(from)
        .bind(to)
        .bind(&lent)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("DELETE FROM app_settings WHERE key = $1").bind(&key).execute(db).await?;
    Ok(())
}

/// What you set on an account goes with it when another copy takes over: its name and terms where the new one has none,
/// its place in the list, and the rules and recurring items that point at it. `was_counted`: `from` is the one you've been
/// using, so its type and spending choice win too.
async fn carry_settings(db: &mut PgConnection, from: Uuid, to: Uuid, was_counted: bool) -> sqlx::Result<()> {
    // Noted, so "Not a duplicate" can take it back out.
    let mut lent: serde_json::Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('name', CASE WHEN t.display_name IS NULL THEN f.display_name END,
                                   'rate', CASE WHEN t.interest_rate_bps IS NULL THEN f.interest_rate_bps END,
                                   'payment', CASE WHEN t.monthly_payment_cents IS NULL THEN f.monthly_payment_cents END,
                                   'type', CASE WHEN $3 AND f.type_locked AND NOT t.type_locked THEN f.account_type END,
                                   'own_type', CASE WHEN $3 AND f.type_locked AND NOT t.type_locked THEN t.account_type END)
         FROM accounts f, accounts t WHERE f.id = $1 AND t.id = $2",
    )
    .bind(from)
    .bind(to)
    .bind(was_counted)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE accounts t SET display_name = coalesce(t.display_name, f.display_name),
           interest_rate_bps = coalesce(t.interest_rate_bps, f.interest_rate_bps),
           monthly_payment_cents = coalesce(t.monthly_payment_cents, f.monthly_payment_cents),
           display_order = CASE WHEN $3 THEN least(t.display_order, f.display_order) ELSE t.display_order END,
           include_in_spending = CASE WHEN $3 THEN f.include_in_spending ELSE t.include_in_spending END,
           account_type = CASE WHEN $3 AND f.type_locked AND NOT t.type_locked THEN f.account_type ELSE t.account_type END,
           type_locked = t.type_locked OR ($3 AND f.type_locked)
         FROM accounts f WHERE f.id = $1 AND t.id = $2",
    )
    .bind(from)
    .bind(to)
    .bind(was_counted)
    .execute(&mut *db)
    .await?;
    for (table, column) in POINTS_AT_ACCOUNT {
        let moved: Vec<i64> = sqlx::query_scalar(&format!(
            "UPDATE {table} SET {column} = $2 WHERE {column} = $1 AND NOT EXISTS (SELECT 1 FROM {table} x WHERE '{table}' = 'recurring' AND x.{column} = $2) RETURNING id"
        ))
        .bind(from)
        .bind(to)
        .fetch_all(&mut *db)
        .await?;
        if !moved.is_empty() {
            lent[format!("{table}.{column}")] = serde_json::json!(moved);
        }
    }
    if lent.as_object().is_some_and(|o| o.values().any(|v| !v.is_null())) {
        settings::set(&mut *db, &lent_key(from, to), &lent).await?;
    }
    Ok(())
}

/// Carries on accounts that came back under a new id, links any new duplicates, then pools their data. Returns how many accounts were marked as duplicates.
pub async fn link(db: &mut PgConnection) -> sqlx::Result<u64> {
    restore_first_copies(&mut *db).await?;
    super::reissued::fold(&mut *db).await?;
    let all = candidates(&mut *db).await?;
    let created: HashMap<Uuid, DateTime<Utc>> = all.iter().map(|c| (c.id, c.created_at)).collect();
    let mut n = 0;
    for (dup, kept) in find(&all) {
        carry_settings(&mut *db, dup, kept, created[&dup] < created[&kept]).await?;
        n += sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true WHERE id = $1 AND duplicate_of IS NULL")
            .bind(dup)
            .bind(kept)
            .execute(&mut *db)
            .await?
            .rows_affected();
        tracing::info!(%dup, %kept, "linked a duplicate account");
    }
    merge(db).await?;
    Ok(n)
}

/// Days apart two providers may date the same settled transaction (one uses the day it was made, the other the day it cleared).
pub const SAME_TXN_DAYS: i64 = 3;

/// A transaction as the cross-source matcher sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct TxnRow {
    pub id: Uuid,
    pub date: NaiveDate,
    pub amount: i64,
    pub pending: bool,
    /// The merchant, as this source names it.
    pub payee: String,
}

/// Pairs each of `a`'s transactions with the same one in `b`: the same amount, at most 3 days apart (5 when either
/// is still pending, since a pending charge carries the day it was made), closest first, each used once.
/// Descriptions aren't compared: two providers word the same charge differently.
pub fn same_transactions(a: &[TxnRow], b: &[TxnRow]) -> HashMap<Uuid, Uuid> {
    let mut by_amount: HashMap<i64, Vec<usize>> = HashMap::new();
    for (j, r) in b.iter().enumerate() {
        by_amount.entry(r.amount).or_default().push(j);
    }
    let mut pairs = vec![];
    for (i, x) in a.iter().enumerate() {
        for &j in by_amount.get(&x.amount).map(Vec::as_slice).unwrap_or(&[]) {
            let y = &b[j];
            let gap = (x.date - y.date).num_days().abs();
            let limit = if x.pending || y.pending { PENDING_MATCH_DAYS } else { SAME_TXN_DAYS };
            if gap <= limit {
                // Closest first; between equally close ones, the one in the same state (both settled, say).
                pairs.push((gap, x.pending != y.pending, i, j));
            }
        }
    }
    pairs.sort_unstable();
    let (mut used_a, mut used_b) = (vec![false; a.len()], vec![false; b.len()]);
    let mut out = HashMap::new();
    for (_, _, i, j) in pairs {
        if !used_a[i] && !used_b[j] {
            used_a[i] = true;
            used_b[j] = true;
            out.insert(a[i].id, b[j].id);
        }
    }
    // Still pending on one side at one amount, posted on the other at another (a tip): one charge, not two. Or pending
    // on both, when one has already heard of the tip.
    for (waiting_a, waiting_b) in [(true, false), (false, true), (true, true)] {
        fn left<'r>(rows: &'r [TxnRow], used: &[bool], pending: bool) -> Vec<(Uuid, NaiveDate, i64, &'r str)> {
            rows.iter().zip(used).filter(|(r, u)| !**u && r.pending == pending).map(|(r, _)| (r.id, r.date, r.amount, r.payee.as_str())).collect()
        }
        let (x, y) = (left(a, &used_a, waiting_a), left(b, &used_b, waiting_b));
        let found = super::txn_ingest::match_changed_amounts(&x, &y);
        for (i, r) in a.iter().enumerate() {
            used_a[i] |= found.contains_key(&r.id);
        }
        let theirs: HashSet<Uuid> = found.values().copied().collect();
        for (j, r) in b.iter().enumerate() {
            used_b[j] |= theirs.contains(&r.id);
        }
        out.extend(found);
    }
    out
}

/// A position on an account's latest day, as the cost-basis lender sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub security_id: i64,
    pub cash: bool,
    pub quantity: f64,
    pub value: i64,
}

fn close(x: f64, y: f64, share: f64) -> bool {
    (x - y).abs() <= (x.abs().max(y.abs()) * share).max(1e-6)
}

/// Pairs the counted copy's positions with the duplicate's (security ids, counted copy's first) when they're one
/// holding: the same security with share counts within 1%; or, for a security the two sources identify differently
/// (a ticker from one, a CUSIP or only a name from the other), the only position on each side with that exact share
/// count and about the same value. Cash is left out (its cost is its value).
pub fn same_positions(kept: &[Position], dup: &[Position]) -> Vec<(i64, i64)> {
    let mut out = vec![];
    let (mut used_k, mut used_d) = (vec![false; kept.len()], vec![false; dup.len()]);
    for (i, k) in kept.iter().enumerate() {
        if let Some(j) = dup.iter().position(|d| d.security_id == k.security_id) {
            // The same security either way; a different share count means the positions differ, not that it's another one.
            used_k[i] = true;
            used_d[j] = true;
            if !k.cash && close(k.quantity, dup[j].quantity, 0.01) {
                out.push((k.security_id, dup[j].security_id));
            }
        }
    }
    let alike = |k: &Position, d: &Position| {
        !k.cash && !d.cash && k.quantity.abs() > 1e-6 && close(k.quantity, d.quantity, 0.0001) && close(k.value as f64, d.value as f64, 0.05)
    };
    for (i, k) in kept.iter().enumerate() {
        if used_k[i] {
            continue;
        }
        let ms: Vec<usize> = (0..dup.len()).filter(|&j| !used_d[j] && alike(k, &dup[j])).collect();
        if let [j] = ms[..]
            && kept.iter().enumerate().filter(|(i2, k2)| !used_k[*i2] && alike(k2, &dup[j])).count() == 1
        {
            used_k[i] = true;
            used_d[j] = true;
            out.push((k.security_id, dup[j].security_id));
        }
    }
    out
}

/// A transaction you changed: a category or kind you chose, a note, a name, a trip, a tax year or splits.
pub(super) const EDITED: &str = "(t.category_locked OR t.kind_locked OR t.note IS NOT NULL OR t.display_name IS NOT NULL OR t.trip_id IS NOT NULL OR t.contribution_year IS NOT NULL OR t.contribution_own_cents IS NOT NULL
    OR EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id))";

/// Gives `to` what you set on `from` (category, kind, note, name, trip, tax year, splits) wherever `to` has nothing of its own.
/// They're the same transaction, so it was first seen when either was.
pub(super) async fn carry_edits(db: &mut PgConnection, from: Uuid, to: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE transactions t SET
           category_id = CASE WHEN f.category_locked AND NOT t.category_locked THEN f.category_id ELSE t.category_id END,
           category_once = CASE WHEN f.category_locked AND NOT t.category_locked THEN f.category_once ELSE t.category_once END,
           also_category_ids = CASE WHEN f.category_locked AND NOT t.category_locked THEN f.also_category_ids ELSE t.also_category_ids END,
           category_locked = t.category_locked OR f.category_locked,
           kind = CASE WHEN f.kind_locked AND NOT t.kind_locked THEN f.kind ELSE t.kind END,
           kind_locked = t.kind_locked OR f.kind_locked,
           review_ignored = t.review_ignored OR f.review_ignored,
           note = coalesce(t.note, f.note), display_name = coalesce(t.display_name, f.display_name), trip_id = coalesce(t.trip_id, f.trip_id),
           contribution_year = coalesce(t.contribution_year, f.contribution_year),
           contribution_own_cents = coalesce(t.contribution_own_cents, f.contribution_own_cents),
           first_seen_at = least(t.first_seen_at, f.first_seen_at), updated_at = now()
         FROM transactions f WHERE f.id = $1 AND t.id = $2",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *db)
    .await?;
    // Copied and made to fit in one go: splits that don't add up are refused when a transaction ends.
    let mut tx = db.begin().await?;
    let copied = sqlx::query(
        "INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, note, position)
         SELECT $2, s.amount_cents, s.category_id, s.note, s.position FROM transaction_splits s
         WHERE s.transaction_id = $1 AND NOT EXISTS (SELECT 1 FROM transaction_splits x WHERE x.transaction_id = $2)",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await?;
    // It may have settled at another amount (a tip).
    if copied.rows_affected() > 0 {
        super::txn_ingest::refit_splits(&mut tx, to).await?;
    }
    tx.commit().await
}

/// Makes what you set on `to` the same as on `from`, the one you've been looking at: an older note, category or split
/// of its own gives way, and one you've since taken off goes.
async fn replace_edits(db: &mut PgConnection, from: Uuid, to: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE transactions t SET category_id = f.category_id, category_once = f.category_once, category_locked = f.category_locked, also_category_ids = f.also_category_ids,
           kind = f.kind, kind_locked = f.kind_locked, review_ignored = f.review_ignored, note = f.note, display_name = f.display_name, trip_id = f.trip_id, contribution_year = f.contribution_year, contribution_own_cents = f.contribution_own_cents, updated_at = now()
         FROM transactions f WHERE f.id = $1 AND t.id = $2",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = $1").bind(to).execute(&mut *db).await?;
    // The splits.
    carry_edits(db, from, to).await
}

/// The id of the transaction a copy was made from.
fn origin(source_txn_id: &str) -> Option<Uuid> {
    source_txn_id.strip_prefix("merged:").and_then(|s| Uuid::parse_str(s).ok())
}

type Loaded = (Uuid, NaiveDate, i64, bool, bool, String);

/// An account's transactions, oldest first, and which of them you changed: only its own (`native_only`), or all but
/// the copies from `not_from`.
async fn load_txns(db: &mut PgConnection, account: Uuid, not_from: Option<Uuid>, native_only: bool) -> sqlx::Result<(Vec<TxnRow>, HashSet<Uuid>)> {
    let rows: Vec<Loaded> = sqlx::query_as(&format!(
        "SELECT t.id, t.posted_date, t.amount_cents, t.pending, {EDITED}, t.payee_normalized FROM transactions t
         WHERE t.account_id = $1 AND ($2::uuid IS NULL OR t.merged_from IS DISTINCT FROM $2) AND (NOT $3 OR t.merged_from IS NULL)
         ORDER BY t.posted_date, t.id"
    ))
    .bind(account)
    .bind(not_from)
    .bind(native_only)
    .fetch_all(&mut *db)
    .await?;
    let edited = rows.iter().filter(|r| r.4).map(|r| r.0).collect();
    Ok((rows.into_iter().map(|(id, date, amount, pending, _, payee)| TxnRow { id, date, amount, pending, payee }).collect(), edited))
}

/// The counted account gets a copy of each transaction only its duplicate has; one both have counts once.
async fn pool_transactions(db: &mut PgConnection, dup: Uuid, kept: Uuid) -> sqlx::Result<()> {
    // Copies follow the row they came from (a pending charge that posted, a reworded description, a changed amount).
    let mut tx = db.begin().await?;
    let followed: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE transactions m SET amount_cents = d.amount_cents, posted_date = d.posted_date, transacted_date = d.transacted_date, description_raw = d.description_raw,
           payee_raw = d.payee_raw, payee_normalized = d.payee_normalized, memo = d.memo, pending = d.pending, updated_at = now()
         FROM transactions d
         WHERE m.account_id = $2 AND m.merged_from = $1 AND d.account_id = $1 AND m.source_txn_id = 'merged:' || d.id
           AND (m.amount_cents, m.posted_date, m.transacted_date, m.description_raw, m.payee_raw, m.memo, m.pending)
               IS DISTINCT FROM (d.amount_cents, d.posted_date, d.transacted_date, d.description_raw, d.payee_raw, d.memo, d.pending)
         RETURNING m.id",
    )
    .bind(dup)
    .bind(kept)
    .fetch_all(&mut *tx)
    .await?;
    for id in followed {
        super::txn_ingest::refit_splits(&mut tx, id).await?;
    }
    tx.commit().await?;
    let (theirs, theirs_edited) = load_txns(db, dup, None, true).await?;
    // Everything the counted account has that didn't come from this duplicate (its own, and copies from a third source).
    let (ours, ours_edited) = load_txns(db, kept, Some(dup), false).await?;
    let matched = same_transactions(&theirs, &ours);
    // What you set on the hidden copy (before the two were linked, or while it was the one counted) carries over.
    for (d, k) in &matched {
        if theirs_edited.contains(d) && !ours_edited.contains(k) {
            carry_edits(db, *d, *k).await?;
        }
    }
    // Only counted accounts are categorized and paired as transfers, so what was worked out while the other copy counted
    // comes across too: without it a card payment loses its other half and reads as income.
    let (from, to): (Vec<Uuid>, Vec<Uuid>) = matched.iter().map(|(d, k)| (*d, *k)).unzip();
    sqlx::query(
        "UPDATE transactions k SET category_id = d.category_id, also_category_ids = d.also_category_ids, kind = d.kind, transfer_group_id = d.transfer_group_id, updated_at = now()
         FROM UNNEST($1::uuid[], $2::uuid[]) AS v(d, k) JOIN transactions d ON d.id = v.d
         WHERE k.id = v.k AND k.category_id IS NULL AND d.category_id IS NOT NULL AND NOT k.category_locked AND NOT k.kind_locked
           AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = k.id)",
    )
    .bind(&from)
    .bind(&to)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE transactions k SET review_ignored = true FROM UNNEST($1::uuid[], $2::uuid[]) AS v(d, k) JOIN transactions d ON d.id = v.d WHERE k.id = v.k AND d.review_ignored AND NOT k.review_ignored")
        .bind(&from)
        .bind(&to)
        .execute(&mut *db)
        .await?;
    // Whichever source had it first, it isn't new when the other one brings it.
    sqlx::query("UPDATE transactions k SET first_seen_at = d.first_seen_at FROM UNNEST($1::uuid[], $2::uuid[]) AS v(d, k) JOIN transactions d ON d.id = v.d WHERE k.id = v.k AND d.first_seen_at < k.first_seen_at")
        .bind(&from)
        .bind(&to)
        .execute(&mut *db)
        .await?;
    let amount: HashMap<Uuid, i64> = theirs.iter().map(|r| (r.id, r.amount)).collect();
    let wanted: HashSet<Uuid> = theirs.iter().map(|r| r.id).filter(|id| !matched.contains_key(id)).collect();
    let copies: Vec<(Uuid, String, NaiveDate, i64, bool)> = sqlx::query_as(&format!(
        "SELECT t.id, t.source_txn_id, t.posted_date, t.amount_cents, ({EDITED} OR t.review_ignored) FROM transactions t WHERE t.account_id = $1 AND t.merged_from = $2 ORDER BY t.created_at, t.id"
    ))
    .bind(kept)
    .bind(dup)
    .fetch_all(&mut *db)
    .await?;
    let mut have = HashSet::new();
    let mut stale = vec![];
    for c in copies {
        match origin(&c.1) {
            Some(o) if wanted.contains(&o) && amount.get(&o) == Some(&c.3) && have.insert(o) => {}
            o => stale.push((c.0, o, c.2, c.3, c.4)),
        }
    }
    let add: Vec<Uuid> = wanted.difference(&have).copied().collect();
    if !add.is_empty() {
        let new: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO transactions (account_id, source_txn_id, posted_date, transacted_date, amount_cents, description_raw, payee_raw, payee_normalized,
                                       memo, pending, category_id, transfer_group_id, category_locked, category_once, kind, kind_locked, note, display_name, trip_id, also_category_ids, review_ignored, contribution_year, contribution_own_cents, source, first_seen_at, merged_from)
             SELECT $2, 'merged:' || d.id, d.posted_date, d.transacted_date, d.amount_cents, d.description_raw, d.payee_raw, d.payee_normalized,
                    d.memo, d.pending, d.category_id, d.transfer_group_id, d.category_locked, d.category_once, d.kind, d.kind_locked, d.note, d.display_name, d.trip_id, d.also_category_ids, d.review_ignored, d.contribution_year, d.contribution_own_cents, d.source, d.first_seen_at, $1
             FROM transactions d WHERE d.account_id = $1 AND d.id = ANY($3)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(dup)
        .bind(kept)
        .bind(&add)
        .fetch_all(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, note, position)
             SELECT m.id, s.amount_cents, s.category_id, s.note, s.position
             FROM transactions m JOIN transactions d ON m.source_txn_id = 'merged:' || d.id AND d.account_id = $1
             JOIN transaction_splits s ON s.transaction_id = d.id WHERE m.id = ANY($2)",
        )
        .bind(dup)
        .bind(&new)
        .execute(&mut *db)
        .await?;
    }
    if stale.is_empty() {
        return Ok(());
    }
    // A copy that's no longer needed: the counted account's own source now has it, or the duplicate's row changed or went.
    // What you set on it moves to the row that took its place, so nothing you did is lost.
    let gone: HashSet<Uuid> = stale.iter().map(|d| d.0).collect();
    let (now_rows, mut now_edited) = load_txns(db, kept, None, false).await?;
    for (id, from, date, amt, edited) in stale {
        if edited {
            let near = || {
                now_rows
                    .iter()
                    .filter(|r| !gone.contains(&r.id) && !now_edited.contains(&r.id) && r.amount == amt && (r.date - date).num_days().abs() <= PENDING_MATCH_DAYS)
                    .min_by_key(|r| (r.date - date).num_days().abs())
                    .map(|r| r.id)
            };
            let next = from.and_then(|o| matched.get(&o).copied()).or_else(near);
            super::txn_ingest::archive(&mut *db, id, if next.is_some() { "replaced_by_posted" } else { "voided_by_provider" }, None).await?;
            if let Some(n) = next {
                carry_edits(db, id, n).await?;
                now_edited.insert(n);
            }
        }
        sqlx::query("DELETE FROM transactions WHERE id = $1").bind(id).execute(&mut *db).await?;
    }
    Ok(())
}

/// Daily balances the counted account lacks, from its duplicate. Only for days up to its own latest, so today's figure is
/// the counted copy's; unless the counted copy stopped syncing (its connection removed, not seen by its source for a week
/// while the duplicate still is, or its source keeps sending an old balance), and then the duplicate's newer days carry it on.
async fn pool_balances(db: &mut PgConnection, dup: Uuid, kept: Uuid, kept_stopped: bool) -> sqlx::Result<()> {
    const CAP: &str = "CASE WHEN $3 THEN 'infinity'::date
        ELSE coalesce((SELECT max(n.as_of_date) FROM balance_snapshots n WHERE n.account_id = $2 AND n.merged_from IS NULL), '-infinity'::date) END";
    sqlx::query(&format!(
        "DELETE FROM balance_snapshots m WHERE m.account_id = $2 AND m.merged_from = $1 AND (m.as_of_date > {CAP}
           OR NOT EXISTS (SELECT 1 FROM balance_snapshots d WHERE d.account_id = $1 AND d.merged_from IS NULL AND d.as_of_date = m.as_of_date))"
    ))
    .bind(dup)
    .bind(kept)
    .bind(kept_stopped)
    .execute(&mut *db)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, available_cents, source, merged_from)
         SELECT $2, d.as_of_date, d.balance_cents, d.available_cents, 'merged:' || d.source, $1
         FROM balance_snapshots d WHERE d.account_id = $1 AND d.merged_from IS NULL AND d.as_of_date <= {CAP}
         ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents, available_cents = excluded.available_cents,
           source = excluded.source, recorded_at = now()
         -- Only a copy from this duplicate follows it; the account's own days and other copies are left alone.
         WHERE balance_snapshots.merged_from = excluded.merged_from
           AND (balance_snapshots.balance_cents, balance_snapshots.available_cents, balance_snapshots.source)
               IS DISTINCT FROM (excluded.balance_cents, excluded.available_cents, excluded.source)"
    ))
    .bind(dup)
    .bind(kept)
    .bind(kept_stopped)
    .execute(&mut *db)
    .await?;
    Ok(())
}

async fn latest_positions(db: &mut PgConnection, account: Uuid) -> sqlx::Result<(Vec<Position>, HashMap<i64, (f64, Option<i64>)>)> {
    let rows: Vec<(i64, bool, f64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT h.security_id, s.security_type = 'cash' OR coalesce(s.symbol, '') LIKE 'CUR:%', h.quantity::float8, h.market_value_cents, h.cost_basis_cents
         FROM holding_snapshots h JOIN securities s ON s.id = h.security_id
         WHERE h.account_id = $1 AND h.as_of_date = (SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = $1)",
    )
    .bind(account)
    .fetch_all(&mut *db)
    .await?;
    let info = rows.iter().map(|r| (r.0, (r.2, r.4))).collect();
    Ok((rows.into_iter().map(|(security_id, cash, quantity, value, _)| Position { security_id, cash, quantity, value }).collect(), info))
}

/// Cost basis one source leaves out (SimpleFIN for Fidelity) and the other has (Plaid): the counted copy borrows it for the
/// same position on its latest day, scaled to its own share count. Re-checked every time, so a position that changed
/// stops borrowing a figure that no longer fits.
async fn lend_cost_basis(db: &mut PgConnection, dup: Uuid, kept: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE holding_snapshots SET cost_basis_cents = NULL, cost_basis_from = NULL
         WHERE account_id = $2 AND cost_basis_from = $1 AND as_of_date = (SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = $2)",
    )
    .bind(dup)
    .bind(kept)
    .execute(&mut *db)
    .await?;
    let (ours, our_info) = latest_positions(db, kept).await?;
    if ours.is_empty() {
        return Ok(());
    }
    let (theirs, their_info) = latest_positions(db, dup).await?;
    for (k, d) in same_positions(&ours, &theirs) {
        let (Some(&(qk, None)), Some(&(qd, Some(cost)))) = (our_info.get(&k), their_info.get(&d)) else { continue };
        if cost <= 0 || qd == 0.0 {
            continue;
        }
        let lent = if qk == qd { cost } else { (cost as f64 * qk / qd).round() as i64 };
        sqlx::query(
            "UPDATE holding_snapshots SET cost_basis_cents = $4, cost_basis_from = $1
             WHERE account_id = $2 AND security_id = $3 AND cost_basis_cents IS NULL
               AND as_of_date = (SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = $2)",
        )
        .bind(dup)
        .bind(kept)
        .bind(k)
        .bind(lent)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

/// Pools each counted account with its duplicates so it shows the most either source knows: transactions only a duplicate
/// has (one both have counts once), daily balances it lacks, and cost basis it's missing. Safe to repeat: copies that are no
/// longer right (the counted account's own source delivered the row, the duplicate's row changed, or the two were unlinked)
/// are taken back out, with what you set on them kept.
pub async fn merge(db: &mut PgConnection) -> sqlx::Result<()> {
    // A copied day the account's own source (or you, or a file) has since written is the account's own.
    sqlx::query("UPDATE balance_snapshots SET merged_from = NULL WHERE merged_from IS NOT NULL AND source NOT LIKE 'merged:%'").execute(&mut *db).await?;
    // Copies between accounts no longer linked (separated, swapped, relinked elsewhere, the lender deleted) go back.
    let orphans: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT x.account_id, x.from_id FROM (
           SELECT account_id, merged_from AS from_id FROM transactions WHERE merged_from IS NOT NULL
           UNION SELECT account_id, merged_from FROM balance_snapshots WHERE merged_from IS NOT NULL
           UNION SELECT account_id, cost_basis_from FROM holding_snapshots WHERE cost_basis_from IS NOT NULL) x
         WHERE NOT EXISTS (SELECT 1 FROM accounts d WHERE d.id = x.from_id AND d.duplicate_of = x.account_id)",
    )
    .fetch_all(&mut *db)
    .await?;
    for (account, from) in orphans {
        take_back(&mut *db, account, from).await?;
    }
    let pairs: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
        // An investment's balance has to go with its holdings, so only plain balances jump ahead when a source is stuck.
        "SELECT d.id, k.id, (NOT k.is_manual OR d.connection_id IS NOT NULL) AND (k.connection_id IS NULL OR coalesce(k.last_seen_at < d.last_seen_at - interval '7 days', false)
           OR (k.account_type NOT IN ('brokerage', 'retirement', 'hsa') AND coalesce(
             (SELECT max(b.as_of_date) FROM balance_snapshots b WHERE b.account_id = k.id AND b.merged_from IS NULL)
             < (SELECT max(b.as_of_date) FROM balance_snapshots b WHERE b.account_id = d.id AND b.merged_from IS NULL) - 1, false)))
         FROM accounts d JOIN accounts k ON k.id = d.duplicate_of ORDER BY d.created_at, d.id",
    )
    .fetch_all(&mut *db)
    .await?;
    for (dup, kept, kept_stopped) in pairs {
        pool_transactions(&mut *db, dup, kept).await?;
        pool_balances(&mut *db, dup, kept, kept_stopped).await?;
        lend_cost_basis(&mut *db, dup, kept).await?;
    }
    Ok(())
}

/// Takes out of `account` everything pooled into it from `from`. What you set on a copied transaction goes back to
/// the one it was copied from (or to the archive, if that's gone).
async fn take_back(db: &mut PgConnection, account: Uuid, from: Uuid) -> sqlx::Result<()> {
    let edited: Vec<(Uuid, String)> = sqlx::query_as(&format!(
        "SELECT t.id, t.source_txn_id FROM transactions t WHERE t.account_id = $1 AND t.merged_from = $2
           AND ({EDITED} OR EXISTS (SELECT 1 FROM transactions o WHERE t.source_txn_id = 'merged:' || o.id AND {}))",
        EDITED.replace("t.", "o.")
    ))
    .bind(account)
    .bind(from)
    .fetch_all(&mut *db)
    .await?;
    for (id, source_txn_id) in edited {
        let back: Option<Uuid> = match origin(&source_txn_id) {
            Some(o) => sqlx::query_scalar("SELECT id FROM transactions WHERE id = $1 AND account_id = $2").bind(o).bind(from).fetch_optional(&mut *db).await?,
            None => None,
        };
        match back {
            Some(o) => replace_edits(db, id, o).await?,
            None => super::txn_ingest::archive(&mut *db, id, "voided_by_provider", None).await?,
        }
    }
    sqlx::query("DELETE FROM transactions WHERE account_id = $1 AND merged_from = $2").bind(account).bind(from).execute(&mut *db).await?;
    sqlx::query("DELETE FROM balance_snapshots WHERE account_id = $1 AND merged_from = $2").bind(account).bind(from).execute(&mut *db).await?;
    sqlx::query("UPDATE holding_snapshots SET cost_basis_cents = NULL, cost_basis_from = NULL WHERE account_id = $1 AND cost_basis_from = $2")
        .bind(account)
        .bind(from)
        .execute(&mut *db)
        .await?;
    Ok(())
}

/// Takes back out everything pooled between these two accounts (both directions).
pub(super) async fn unmerge(db: &mut PgConnection, a: Uuid, b: Uuid) -> sqlx::Result<()> {
    take_back(&mut *db, a, b).await?;
    take_back(db, b, a).await
}

/// Makes `id` (now a duplicate) the copy that counts, and its current kept copy the duplicate.
/// Other duplicates of the old copy move over too.
pub async fn swap(db: &mut PgConnection, id: Uuid) -> sqlx::Result<bool> {
    let Some(old): Option<Uuid> = sqlx::query_scalar("SELECT duplicate_of FROM accounts WHERE id = $1").bind(id).fetch_optional(&mut *db).await?.flatten()
    else {
        return Ok(false);
    };
    let others: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE duplicate_of = $1").bind(old).fetch_all(&mut *db).await?;
    for o in others.iter().chain([&id]) {
        unmerge(&mut *db, *o, old).await?;
    }
    carry_settings(&mut *db, old, id, true).await?;
    // Where both have a transaction, the one you've been seeing (and changing) is right.
    let (seen, seen_edited) = load_txns(&mut *db, old, None, true).await?;
    let (other, other_edited) = load_txns(&mut *db, id, None, true).await?;
    for (s, o) in same_transactions(&seen, &other) {
        if seen_edited.contains(&s) || other_edited.contains(&o) {
            replace_edits(&mut *db, s, o).await?;
        }
    }
    sqlx::query("UPDATE accounts SET duplicate_of = NULL, hidden = false WHERE id = $1").bind(id).execute(&mut *db).await?;
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE duplicate_of = $2 OR id = $2").bind(id).bind(old).execute(&mut *db).await?;
    merge(db).await?;
    Ok(true)
}

/// "Not a duplicate": shows the account again, takes back what it lent the other copy, and never links it automatically.
pub async fn separate(db: &mut PgConnection, id: Uuid) -> sqlx::Result<bool> {
    let Some(kept): Option<Uuid> = sqlx::query_scalar("SELECT duplicate_of FROM accounts WHERE id = $1").bind(id).fetch_optional(&mut *db).await?.flatten()
    else {
        return Ok(false);
    };
    unmerge(&mut *db, id, kept).await?;
    give_back_settings(&mut *db, id, kept).await?;
    give_back_settings(&mut *db, kept, id).await?;
    sqlx::query("UPDATE accounts SET duplicate_of = NULL, hidden = false, not_duplicate = true WHERE id = $1").bind(id).execute(&mut *db).await?;
    Ok(true)
}

/// You say two accounts are the same one: `dup` stops counting and `kept` takes over its data.
/// Returns why not when it can't be done.
pub async fn mark(db: &mut PgConnection, kept: Uuid, dup: Uuid) -> sqlx::Result<Result<(), &'static str>> {
    if kept == dup {
        return Ok(Err("Pick two different accounts"));
    }
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as("SELECT id, duplicate_of FROM accounts WHERE id = ANY($1)").bind(vec![kept, dup]).fetch_all(&mut *db).await?;
    if rows.len() != 2 {
        return Ok(Err("That account no longer exists"));
    }
    // If the one to keep was itself a duplicate, its own kept copy is the one that counts.
    let kept = rows.iter().find(|r| r.0 == kept).and_then(|r| r.1).unwrap_or(kept);
    if kept == dup {
        return Ok(Err("Those are already linked"));
    }
    carry_settings(&mut *db, dup, kept, false).await?;
    // Anything that was a duplicate of `dup` follows it.
    sqlx::query("UPDATE accounts SET duplicate_of = $1 WHERE duplicate_of = $2").bind(kept).bind(dup).execute(&mut *db).await?;
    sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true, not_duplicate = false WHERE id = $1").bind(dup).bind(kept).execute(&mut *db).await?;
    merge(db).await?;
    Ok(Ok(()))
}

#[cfg(test)]
#[path = "dedupe_tests.rs"]
mod tests;
