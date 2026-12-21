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
//! The copy with more data (holdings, then transactions, then the older one) is
//! kept. The other gets `duplicate_of` and is hidden; the database refuses to
//! show a duplicate (see migration 0006), so it can't come back into a total.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use regex::Regex;
use sqlx::PgConnection;
use std::sync::LazyLock;
use uuid::Uuid;

use crate::models::group_of;

#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub id: Uuid,
    pub connection_id: Option<Uuid>,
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

/// The name with the institution's words, numbers and punctuation taken out:
/// "Robinhood Credit Card **6109 (6109)" at Robinhood -> "credit card".
pub fn base_name(institution: &str, name: &str) -> String {
    name_words(institution, name).join(" ")
}

/// Words that say what kind of company it is rather than which one.
const INSTITUTION_FILLER: [&str; 46] = [
    "the", "of", "by", "and", "from", "at", "bank", "banks", "banking", "investments", "investment", "invest", "investing", "financial", "finance",
    "credit", "card", "cards", "usa", "na", "inc", "corp", "corporation", "co", "company", "group", "services", "service", "online", "direct",
    "loan", "loans", "servicing", "lending", "mortgage", "llc", "ltd", "securities", "brokerage", "wealth", "management", "markets", "national",
    "association", "fcu", "account",
];
/// Words too common to say which institution it is on their own ("One", "First", "Citizens").
const GENERIC: [&str; 34] = [
    "first", "american", "america", "savings", "federal", "union", "trust", "community", "state", "citizens", "city", "peoples", "united", "home",
    "security", "capital", "one", "central", "west", "east", "north", "south", "pacific", "mutual", "county", "valley", "commerce", "farmers",
    "merchants", "liberty", "premier", "members", "health", "us",
];
/// Names providers spell differently for the same company.
const INSTITUTION_PHRASES: [(&str, &str); 24] = [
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
];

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
fn compatible(a: &str, b: &str) -> bool {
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
    if a.id == b.id || !different_source || !same_institution(&a.institution, &b.institution) {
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
    if digits_match || overlap.is_some_and(|o| o >= 0.6) || (shared >= 3 && shared * 2 >= of) {
        return Some(Evidence::Strong);
    }
    // Two synced copies report today's balance, so balances far apart mean two accounts, whatever
    // the names say. (A manual balance can be months old, so it doesn't count against a match.)
    if !a.is_manual && !b.is_manual && balances_disagree(a, b) {
        return None;
    }
    let (x, y) = (name_words(&a.institution, &a.source_name), name_words(&b.institution, &b.source_name));
    let (short, long) = if x.len() <= y.len() { (&x, &y) } else { (&y, &x) };
    // The same name, or one name inside the other ("401(k)" and "ACME 401(K) Plan") with the same balance.
    if !short.is_empty() && (x == y || (short.iter().all(|w| long.contains(w)) && balances_agree(a, b))) {
        return Some(Evidence::Name);
    }
    balance_gap(a, b).map(|_| Evidence::Balance)
}

/// Whether two accounts are the same real account, on any evidence.
pub fn same_account(a: &Candidate, b: &Candidate) -> bool {
    evidence(a, b).is_some()
}

/// Which of two copies to keep: synced over manual, then more holdings, more transactions, older.
fn keep_first(a: &Candidate, b: &Candidate) -> bool {
    (!a.is_manual, a.holdings, a.txns, std::cmp::Reverse(a.created_at)) >= (!b.is_manual, b.holdings, b.txns, std::cmp::Reverse(b.created_at))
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
    // The sources each account already stands for. One source never sends the same account
    // twice, so an account can't absorb a second copy from a source it already has.
    // Manual accounts count as one source: two of them are two accounts you added.
    let mut sources: Vec<Vec<(bool, Option<Uuid>)>> = candidates.iter().map(|c| vec![(c.is_manual, c.connection_id.filter(|_| !c.is_manual))]).collect();
    let mut gone = vec![false; n];
    let mut out = vec![];
    loop {
        let best = |i: usize| -> Option<usize> {
            let ms: Vec<(usize, Evidence)> = (0..n)
                .filter(|&j| !gone[j] && !sources[j].iter().any(|s| sources[i].contains(s)))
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
            let moved = std::mem::take(&mut sources[dup]);
            sources[kept].extend(moved);
            gone[dup] = true;
            linked = true;
        }
        if linked {
            continue;
        }
        // No clear pairs left. The same account from three or more sources ties with itself
        // (each copy matches the others equally); when every copy matches every other one by
        // name or better and they're all from different sources, they're one account.
        let ok = |x: usize, y: usize| ev[x][y].is_some_and(|e| e >= Evidence::Name) && !sources[x].iter().any(|s| sources[y].contains(s));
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
            let moved = std::mem::take(&mut sources[d]);
            sources[kept].extend(moved);
            gone[d] = true;
        }
    }
}

/// Every account that could still be linked, with what's needed to compare them.
/// Accounts you hid, already-linked duplicates and ones you marked "not a duplicate" are left out.
async fn candidates(db: &mut PgConnection) -> sqlx::Result<Vec<Candidate>> {
    type Row = (Uuid, Option<Uuid>, bool, String, String, String, Option<String>, i64, i64, DateTime<Utc>, Option<i64>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.id, a.connection_id, a.is_manual, a.institution, a.source_name, a.account_type, a.extra->>'mask',
           (SELECT count(*) FROM holding_snapshots h WHERE h.account_id = a.id),
           (SELECT count(*) FROM transactions t WHERE t.account_id = a.id), a.created_at,
           (SELECT b.balance_cents FROM balance_snapshots b WHERE b.account_id = a.id ORDER BY b.as_of_date DESC LIMIT 1)
         FROM accounts a WHERE NOT a.hidden AND a.duplicate_of IS NULL AND NOT a.not_duplicate",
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
        .map(|(id, connection_id, is_manual, institution, source_name, account_type, mask, holdings, txns, created_at, balance)| Candidate {
            id,
            connection_id,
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

/// Links any new duplicates, then pools their data. Returns how many accounts were marked as duplicates.
pub async fn link(db: &mut PgConnection) -> sqlx::Result<u64> {
    let all = candidates(&mut *db).await?;
    let mut n = 0;
    for (dup, kept) in find(&all) {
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

/// Gives each counted account the transactions and daily balances its duplicates have and it lacks
/// (balances only for days up to its own latest, so today's figure always comes from the copy that counts),
/// so it holds the most history either source knows. Safe to repeat: a copied row is dropped again
/// once the counted account's own source delivers it, and nothing the account already has is touched.
pub async fn merge(db: &mut PgConnection) -> sqlx::Result<()> {
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as("SELECT id, duplicate_of FROM accounts WHERE duplicate_of IS NOT NULL").fetch_all(&mut *db).await?;
    for (dup, kept) in pairs {
        // Rows copied earlier that the account's own source has since delivered.
        sqlx::query(
            "DELETE FROM transactions m WHERE m.account_id = $2 AND m.merged_from = $1 AND
               (SELECT count(*) FROM transactions n WHERE n.account_id = $2 AND n.merged_from IS NULL AND n.posted_date = m.posted_date AND n.amount_cents = m.amount_cents)
               >= (SELECT count(*) FROM transactions d WHERE d.account_id = $1 AND d.merged_from IS NULL AND d.posted_date = m.posted_date AND d.amount_cents = m.amount_cents)",
        )
        .bind(dup)
        .bind(kept)
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO transactions (account_id, source_txn_id, posted_date, transacted_date, amount_cents, description_raw, payee_raw, payee_normalized,
                                       memo, pending, category_id, kind, note, source, merged_from)
             SELECT $2, 'merged:' || d.id, d.posted_date, d.transacted_date, d.amount_cents, d.description_raw, d.payee_raw, d.payee_normalized,
                    d.memo, d.pending, d.category_id, d.kind, d.note, d.source, $1
             FROM (SELECT t.*, row_number() OVER (PARTITION BY posted_date, amount_cents ORDER BY created_at, id) AS rn
                   FROM transactions t WHERE t.account_id = $1 AND t.merged_from IS NULL) d
             WHERE d.rn > (SELECT count(*) FROM transactions k WHERE k.account_id = $2 AND k.posted_date = d.posted_date AND k.amount_cents = d.amount_cents)
             ON CONFLICT DO NOTHING",
        )
        .bind(dup)
        .bind(kept)
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "DELETE FROM balance_snapshots m WHERE m.account_id = $2 AND m.merged_from = $1 AND
               (EXISTS (SELECT 1 FROM balance_snapshots n WHERE n.account_id = $2 AND n.merged_from IS NULL AND n.as_of_date = m.as_of_date)
                OR m.as_of_date > coalesce((SELECT max(as_of_date) FROM balance_snapshots n WHERE n.account_id = $2 AND n.merged_from IS NULL), '-infinity'))",
        )
        .bind(dup)
        .bind(kept)
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, available_cents, source, merged_from)
             SELECT $2, d.as_of_date, d.balance_cents, d.available_cents, d.source, $1
             FROM balance_snapshots d WHERE d.account_id = $1 AND d.merged_from IS NULL
               AND d.as_of_date <= coalesce((SELECT max(as_of_date) FROM balance_snapshots n WHERE n.account_id = $2 AND n.merged_from IS NULL), '-infinity')
             ON CONFLICT DO NOTHING",
        )
        .bind(dup)
        .bind(kept)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

/// Takes back out everything `merge` copied between these two accounts (both directions).
async fn unmerge(db: &mut PgConnection, a: Uuid, b: Uuid) -> sqlx::Result<()> {
    for table in ["transactions", "balance_snapshots"] {
        sqlx::query(&format!("DELETE FROM {table} WHERE (account_id = $1 AND merged_from = $2) OR (account_id = $2 AND merged_from = $1)"))
            .bind(a)
            .bind(b)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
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
    // Anything that was a duplicate of `dup` follows it.
    sqlx::query("UPDATE accounts SET duplicate_of = $1 WHERE duplicate_of = $2").bind(kept).bind(dup).execute(&mut *db).await?;
    sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true, not_duplicate = false WHERE id = $1").bind(dup).bind(kept).execute(&mut *db).await?;
    merge(db).await?;
    Ok(Ok(()))
}

#[cfg(test)]
#[path = "dedupe_tests.rs"]
mod tests;
