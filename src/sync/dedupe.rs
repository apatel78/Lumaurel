//! Finds the same real account arriving through two sources (Robinhood through
//! both SimpleFIN and Plaid, say) and makes sure only one copy counts.
//!
//! Two accounts are the same when they come from different connections, are at
//! the same institution, are the same kind of account (both cards, both
//! brokerage...), and either end in the same last four digits or, when one side
//! has no digits, have the same name once the institution's name and any digits
//! are removed ("Robinhood Roth IRA (5233)" and "Robinhood Roth IRA").
//! Only one-to-one matches are linked; anything ambiguous is left alone.
//!
//! The copy with more data (holdings, then transactions, then the older one) is
//! kept. The other gets `duplicate_of` and is hidden; the database refuses to
//! show a duplicate (see migration 0006), so it can't come back into a total.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use regex::Regex;
use sqlx::PgConnection;
use std::sync::LazyLock;
use uuid::Uuid;

use crate::models::group_of;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Candidate {
    pub id: Uuid,
    pub connection_id: Option<Uuid>,
    pub is_manual: bool,
    pub institution: String,
    pub source_name: String,
    pub account_type: String,
    pub mask: Option<String>,
    pub holdings: i64,
    pub txns: i64,
    pub created_at: DateTime<Utc>,
}

static DIGITS_IN_PARENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((?:[^)]*?)(\d{4})\)").unwrap());
static STARRED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\*|x|X|…|\.\.\.)+\s?(\d{4})\b").unwrap());
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\*xX…]*\d+").unwrap());

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The last four digits of the account number, from the provider's mask or the name
/// ("Checking (3069)", "Card **5334", "Visa ...1234").
pub fn last4(name: &str, mask: Option<&str>) -> Option<String> {
    if let Some(m) = mask.map(str::trim)
        && m.len() >= 4
        && m.chars().all(|c| c.is_ascii_digit())
    {
        return Some(m[m.len() - 4..].to_string());
    }
    DIGITS_IN_PARENS
        .captures_iter(name)
        .last()
        .or_else(|| STARRED.captures_iter(name).last())
        .map(|c| c[1].to_string())
}

/// The name with the institution's words, numbers and punctuation taken out:
/// "Robinhood Credit Card **5334 (5334)" at Robinhood -> "credit card".
pub fn base_name(institution: &str, name: &str) -> String {
    let inst = words(institution);
    words(&NUMBERS.replace_all(name, " ")).into_iter().filter(|w| !inst.contains(w)).collect::<Vec<_>>().join(" ")
}

/// "Robinhood" and "Robinhood Markets" are the same institution; "Chase" and "Capital One" aren't.
pub fn same_institution(a: &str, b: &str) -> bool {
    let (a, b) = (words(a).concat(), words(b).concat());
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || (a.len().min(b.len()) >= 4 && (a.contains(&b) || b.contains(&a)))
}

/// Whether two accounts are the same real account (see the module comment).
pub fn same_account(a: &Candidate, b: &Candidate) -> bool {
    let different_source = a.is_manual || b.is_manual || a.connection_id != b.connection_id;
    if a.id == b.id || !different_source || group_of(&a.account_type) != group_of(&b.account_type) || !same_institution(&a.institution, &b.institution) {
        return false;
    }
    match (last4(&a.source_name, a.mask.as_deref()), last4(&b.source_name, b.mask.as_deref())) {
        (Some(x), Some(y)) => x == y,
        _ => {
            let (x, y) = (base_name(&a.institution, &a.source_name), base_name(&b.institution, &b.source_name));
            !x.is_empty() && x == y
        }
    }
}

/// Which of two copies to keep: synced over manual, then more holdings, more transactions, older.
fn keep_first(a: &Candidate, b: &Candidate) -> bool {
    (!a.is_manual, a.holdings, a.txns, std::cmp::Reverse(a.created_at)) >= (!b.is_manual, b.holdings, b.txns, std::cmp::Reverse(b.created_at))
}

/// Pairs (duplicate, kept) among the candidates, only where each side matches exactly one other.
pub fn find(candidates: &[Candidate]) -> Vec<(Uuid, Uuid)> {
    let mut matches: HashMap<Uuid, Vec<usize>> = HashMap::new();
    for (i, a) in candidates.iter().enumerate() {
        for (j, b) in candidates.iter().enumerate().skip(i + 1) {
            if same_account(a, b) {
                matches.entry(a.id).or_default().push(j);
                matches.entry(b.id).or_default().push(i);
            }
        }
    }
    let mut out = vec![];
    for (i, a) in candidates.iter().enumerate() {
        let Some(m) = matches.get(&a.id) else { continue };
        if m.len() != 1 || m[0] < i {
            continue;
        }
        let b = &candidates[m[0]];
        if matches.get(&b.id).map(Vec::len) != Some(1) {
            continue;
        }
        out.push(if keep_first(a, b) { (b.id, a.id) } else { (a.id, b.id) });
    }
    out
}

/// Links any new duplicates. Returns how many accounts were marked as duplicates.
/// Accounts you hid, already-linked duplicates and ones you marked "not a duplicate" are skipped.
pub async fn link(db: &mut PgConnection) -> sqlx::Result<u64> {
    let candidates: Vec<Candidate> = sqlx::query_as(
        "SELECT a.id, a.connection_id, a.is_manual, a.institution, a.source_name, a.account_type, a.extra->>'mask' AS mask,
           (SELECT count(*) FROM holding_snapshots h WHERE h.account_id = a.id) AS holdings,
           (SELECT count(*) FROM transactions t WHERE t.account_id = a.id) AS txns, a.created_at
         FROM accounts a WHERE NOT a.hidden AND a.duplicate_of IS NULL AND NOT a.not_duplicate",
    )
    .fetch_all(&mut *db)
    .await?;
    let mut n = 0;
    for (dup, kept) in find(&candidates) {
        n += sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true WHERE id = $1 AND duplicate_of IS NULL")
            .bind(dup)
            .bind(kept)
            .execute(&mut *db)
            .await?
            .rows_affected();
        tracing::info!(%dup, %kept, "linked a duplicate account");
    }
    Ok(n)
}

/// Makes `id` (now a duplicate) the copy that counts, and its current kept copy the duplicate.
/// Other duplicates of the old copy move over too.
pub async fn swap(db: &mut PgConnection, id: Uuid) -> sqlx::Result<bool> {
    let Some(old): Option<Uuid> = sqlx::query_scalar("SELECT duplicate_of FROM accounts WHERE id = $1").bind(id).fetch_optional(&mut *db).await?.flatten()
    else {
        return Ok(false);
    };
    sqlx::query("UPDATE accounts SET duplicate_of = NULL, hidden = false WHERE id = $1").bind(id).execute(&mut *db).await?;
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE duplicate_of = $2 OR id = $2").bind(id).bind(old).execute(&mut *db).await?;
    Ok(true)
}

/// "Not a duplicate": shows the account again and never links it automatically.
pub async fn separate(db: &mut PgConnection, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query("UPDATE accounts SET duplicate_of = NULL, hidden = false, not_duplicate = true WHERE id = $1 AND duplicate_of IS NOT NULL")
        .bind(id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(conn: u8, inst: &str, name: &str, t: &str) -> Candidate {
        Candidate {
            id: Uuid::new_v4(),
            connection_id: Some(Uuid::from_u128(conn as u128)),
            is_manual: false,
            institution: inst.into(),
            source_name: name.into(),
            account_type: t.into(),
            mask: None,
            holdings: 0,
            txns: 0,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn reads_last_four_digits_and_base_names() {
        assert_eq!(last4("Checking (3069)", None).as_deref(), Some("3069"));
        assert_eq!(last4("Robinhood Credit Card **5334 (5334)", None).as_deref(), Some("5334"));
        assert_eq!(last4("Visa ...1234", None).as_deref(), Some("1234"));
        assert_eq!(last4("Robinhood Roth IRA", Some("5233")).as_deref(), Some("5233"));
        assert_eq!(last4("Robinhood Roth IRA", None), None);
        assert_eq!(base_name("Robinhood", "Robinhood Credit Card **5334 (5334)"), "credit card");
        assert_eq!(base_name("Robinhood", "Robinhood Credit Card"), "credit card");
        assert_eq!(base_name("Robinhood", "Crypto (5690)"), "crypto");
        assert!(same_institution("Robinhood", "Robinhood Markets"));
        assert!(!same_institution("Chase", "Charles Schwab"));
    }

    #[test]
    fn the_robinhood_accounts_from_both_sources_pair_up() {
        let simplefin = [
            ("Checking (3069)", "checking"),
            ("Crypto (5690)", "brokerage"),
            ("Robinhood Credit Card **5334 (5334)", "credit_card"),
            ("Robinhood Roth IRA (5233)", "retirement"),
            ("Robinhood individual (4195)", "brokerage"),
            ("Robinhood traditional IRA (0790)", "retirement"),
            ("Savings (0285)", "savings"),
        ];
        let plaid = [
            ("Robinhood Checking", "checking"),
            ("Robinhood Crypto", "brokerage"),
            ("Robinhood Credit Card", "credit_card"),
            ("Robinhood Roth IRA", "retirement"),
            ("Robinhood individual", "brokerage"),
            ("Robinhood traditional IRA", "retirement"),
            ("Robinhood Savings", "savings"),
        ];
        let mut all: Vec<Candidate> = simplefin.iter().map(|(n, t)| Candidate { holdings: 3, ..c(1, "Robinhood", n, t) }).collect();
        all.extend(plaid.iter().map(|(n, t)| c(2, "Robinhood", n, t)));
        let pairs = find(&all);
        assert_eq!(pairs.len(), 7, "every account paired once");
        for (dup, kept) in &pairs {
            let (d, k) = (all.iter().find(|a| a.id == *dup).unwrap(), all.iter().find(|a| a.id == *kept).unwrap());
            assert_eq!(base_name("Robinhood", &d.source_name), base_name("Robinhood", &k.source_name));
            assert_eq!(k.connection_id, Some(Uuid::from_u128(1)), "the copy with holdings is kept");
        }
    }

    #[test]
    fn different_accounts_are_never_paired() {
        // Same connection: two real cards.
        assert!(find(&[c(1, "Chase", "Freedom (1111)", "credit_card"), c(1, "Chase", "Freedom (1111)", "credit_card")]).is_empty());
        // Different last four.
        assert!(find(&[c(1, "Chase", "Card (1111)", "credit_card"), c(2, "Chase", "Card (2222)", "credit_card")]).is_empty());
        // Different kinds of account.
        assert!(find(&[c(1, "Schwab", "Schwab (1111)", "checking"), c(2, "Schwab", "Schwab (1111)", "brokerage")]).is_empty());
        // Different institutions.
        assert!(find(&[c(1, "Chase", "Checking (1111)", "checking"), c(2, "Capital One", "Checking (1111)", "checking")]).is_empty());
        // Ambiguous: two checking accounts on one side, a plain "Checking" on the other.
        assert!(find(&[c(1, "Ally", "Checking (1111)", "checking"), c(1, "Ally", "Checking (2222)", "checking"), c(2, "Ally", "Checking", "checking")]).is_empty());
        // Nothing left of the name to compare.
        assert!(find(&[c(1, "Ally", "Ally", "savings"), c(2, "Ally", "Ally Bank", "savings")]).is_empty());
    }

    #[test]
    fn a_synced_copy_beats_a_manual_one() {
        let manual = Candidate { is_manual: true, connection_id: None, holdings: 9, ..c(0, "HealthEquity", "HealthEquity HSA (1234)", "hsa") };
        let synced = c(1, "HealthEquity", "HSA (1234)", "hsa");
        assert_eq!(find(&[manual.clone(), synced.clone()]), vec![(manual.id, synced.id)]);
    }
}
