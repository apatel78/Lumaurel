//! Upserts a provider's transactions for one account. Re-syncing never
//! duplicates; pending charges that vanish are matched to their posted
//! version (keeping your category and note). Nothing is lost: a pending row
//! that leaves the ledger (replaced or voided) is first copied, with its
//! splits, to `archived_transactions`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::payees;
use crate::providers::Txn;

/// Days apart a pending charge and its posted version may be.
pub const PENDING_MATCH_DAYS: i64 = 5;

#[derive(Debug, Default, Clone, Copy)]
pub struct IngestResult {
    pub added: i64,
    pub updated: i64,
    pub pending_resolved: i64,
}

/// Pairs what's left over from `match_pending_to_posted` by merchant: a tip, or a gas station's hold, posts with another amount.
/// Each is (key, date, amount, merchant), and only one amount near the other counts (between half and double).
pub fn match_changed_amounts<P: Copy + Eq + std::hash::Hash, Q: Clone + Eq + std::hash::Hash>(pending: &[(P, NaiveDate, i64, &str)], posted: &[(Q, NaiveDate, i64, &str)]) -> HashMap<P, Q> {
    let mut pairs = vec![];
    for (i, (_, pdate, pamt, pwho)) in pending.iter().enumerate() {
        for (j, (_, qdate, qamt, qwho)) in posted.iter().enumerate() {
            let (gap, off) = ((*pdate - *qdate).num_days().abs(), (pamt - qamt).abs());
            if gap <= PENDING_MATCH_DAYS && near_amounts(*pamt, *qamt) && same_merchant(pwho, qwho) {
                pairs.push((off, gap, i, j));
            }
        }
    }
    pairs.sort_unstable();
    let (mut used_p, mut used_q) = (HashSet::new(), HashSet::new());
    let mut out = HashMap::new();
    for (_, _, i, j) in pairs {
        if !used_p.contains(&i) && !used_q.contains(&j) {
            used_p.insert(i);
            used_q.insert(j);
            out.insert(pending[i].0, posted[j].0.clone());
        }
    }
    out
}

/// The same direction, and neither more than twice the other.
fn near_amounts(a: i64, b: i64) -> bool {
    a.signum() == b.signum() && a != 0 && a.abs() <= b.abs() * 2 && b.abs() <= a.abs() * 2
}

/// Merchant names as two feeds write them: the same, or one the start of the other ("BLUE BOTTLE", "BLUE BOTTLE COFFEE").
pub(super) fn same_merchant(a: &str, b: &str) -> bool {
    let key = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let (a, b) = (key(a), key(b));
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    !short.is_empty() && (a == b || (short.len() >= 5 && long.starts_with(short.as_str())))
}

/// Pairs vanished pending rows with posted ones: same amount, at most 5 days apart, closest first.
/// `came_after` says whether that posted one arrived later: one that was already there is another purchase.
pub fn match_pending_to_posted(pending: &[(Uuid, NaiveDate, i64)], posted: &[(String, NaiveDate, i64)], came_after: impl Fn(Uuid, &str) -> bool) -> HashMap<Uuid, String> {
    let mut pairs = vec![];
    for (pid, pdate, pamt) in pending {
        for (sid, qdate, qamt) in posted {
            if qamt != pamt || !came_after(*pid, sid) {
                continue;
            }
            let gap = (*pdate - *qdate).num_days().abs();
            if gap <= PENDING_MATCH_DAYS {
                pairs.push((*pid, sid.clone(), gap));
            }
        }
    }
    pairs.sort_by_key(|p| p.2);
    let mut out = HashMap::new();
    let mut used = HashSet::new();
    for (pid, sid, _) in pairs {
        if out.contains_key(&pid) || used.contains(&sid) {
            continue;
        }
        used.insert(sid.clone());
        out.insert(pid, sid);
    }
    out
}

const UPSERT: &str = "INSERT INTO transactions (account_id, source_txn_id, posted_date, transacted_date, amount_cents, description_raw, payee_raw,
    payee_normalized, memo, pending, kind, source, raw, created_at, first_seen_at, updated_at)
  VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14, $14)
  ON CONFLICT (account_id, source_txn_id) DO UPDATE SET
    posted_date = excluded.posted_date, transacted_date = excluded.transacted_date, amount_cents = excluded.amount_cents,
    description_raw = excluded.description_raw, payee_raw = excluded.payee_raw, payee_normalized = excluded.payee_normalized,
    memo = excluded.memo, pending = excluded.pending, raw = excluded.raw, updated_at = excluded.updated_at
  -- Only touch rows whose provider data actually changed.
  WHERE (transactions.posted_date, transactions.transacted_date, transactions.amount_cents, transactions.description_raw,
         transactions.payee_raw, transactions.memo, transactions.pending)
    IS DISTINCT FROM (excluded.posted_date, excluded.transacted_date, excluded.amount_cents, excluded.description_raw,
         excluded.payee_raw, excluded.memo, excluded.pending)
  RETURNING (xmax = 0) AS inserted";

/// A "description" that is only a date, like "09/19/2033": a loan's payoff date, not a transaction.
pub fn is_just_a_date(description: &str) -> bool {
    static DATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^\s*\d{1,2}/\d{1,2}/\d{2,4}\s*$").expect("valid"));
    DATE.is_match(description)
}

/// Drops junk a provider already gave us for a loan: everything on a paid-off loan, and date-only rows.
/// Anything you touched (a note, a locked category, splits) stays.
pub async fn remove_loan_junk(db: &mut PgConnection, account_id: Uuid, source: &str, paid_off: bool) -> sqlx::Result<usize> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT t.id FROM transactions t WHERE t.account_id = $1 AND t.source = $2 AND t.note IS NULL AND NOT t.category_locked AND NOT t.kind_locked
           AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
           AND ($3 OR t.description_raw ~ '^[[:space:]]*[0-9]{1,2}/[0-9]{1,2}/[0-9]{2,4}[[:space:]]*$')",
    )
    .bind(account_id)
    .bind(source)
    .bind(paid_off)
    .fetch_all(&mut *db)
    .await?;
    // Nothing is lost for good: each row is archived first.
    for id in &ids {
        archive(&mut *db, *id, "loan_junk", None).await?;
        sqlx::query("DELETE FROM transactions WHERE id = $1").bind(id).execute(&mut *db).await?;
    }
    Ok(ids.len())
}

#[allow(clippy::too_many_arguments)]
pub async fn ingest(
    db: &mut PgConnection,
    account_id: Uuid,
    source: &str,
    txns: &[Txn],
    window_start: NaiveDate,
    window_end: NaiveDate,
    // Whether pending ones were asked for. If not, one that's missing says nothing: it hasn't gone.
    with_pending: bool,
    today: NaiveDate,
    now: DateTime<Utc>,
) -> sqlx::Result<IngestResult> {
    let mut r = IngestResult::default();
    let mut seen: Vec<String> = vec![];
    let mut posted_seen = vec![];
    for t in txns {
        let posted = t.posted_date.or(t.transacted_date).unwrap_or(today);
        seen.push(t.source_txn_id.clone());
        if !t.pending {
            posted_seen.push((t.source_txn_id.clone(), posted, t.amount_cents));
        }
        let inserted: Option<bool> = sqlx::query_scalar(UPSERT)
            .bind(account_id)
            .bind(&t.source_txn_id)
            .bind(posted)
            .bind(t.transacted_date)
            .bind(t.amount_cents)
            .bind(&t.description)
            .bind(&t.payee)
            .bind(payees::for_txn(t.payee.as_deref(), &t.description))
            .bind(&t.memo)
            .bind(t.pending)
            .bind(if t.amount_cents > 0 { "income" } else { "expense" })
            .bind(source)
            .bind(&t.raw)
            .bind(now)
            .fetch_optional(&mut *db)
            .await?;
        match inserted {
            Some(true) => r.added += 1,
            Some(false) => r.updated += 1,
            None => {}
        }
    }

    // A bank can change an amount after the fact.
    if r.updated > 0 {
        let broken: Vec<Uuid> = sqlx::query_scalar(
            "SELECT t.id FROM transactions t
             WHERE t.account_id = $1 AND EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
               AND t.amount_cents <> (SELECT sum(amount_cents) FROM transaction_splits x WHERE x.transaction_id = t.id)",
        )
        .bind(account_id)
        .fetch_all(&mut *db)
        .await?;
        for id in broken {
            refit_splits(&mut *db, id).await?;
        }
    }

    let (joined, new) = join_sent_again(&mut *db, account_id, source, &seen, window_start, window_end, now).await?;
    r.added -= new;
    r.updated += joined;

    if !with_pending {
        return Ok(r);
    }

    // Pending rows in the covered window that the provider stopped reporting. Copies from the account's other source
    // (merged_from) aren't this one's to report: they follow the row they came from.
    #[derive(sqlx::FromRow)]
    struct Vanished {
        id: Uuid,
        posted_date: NaiveDate,
        amount_cents: i64,
        payee_normalized: String,
        source_txn_id: String,
        created_at: DateTime<Utc>,
    }
    let vanished: Vec<Vanished> = sqlx::query_as(
        "SELECT id, posted_date, amount_cents, payee_normalized, source_txn_id, created_at FROM transactions
         WHERE account_id = $1 AND pending AND merged_from IS NULL AND posted_date BETWEEN $2 AND $3 AND NOT (source_txn_id = ANY($4))",
    )
    .bind(account_id)
    .bind(window_start)
    .bind(window_end)
    .bind(&seen)
    .fetch_all(&mut *db)
    .await?;
    if !vanished.is_empty() {
        let pending: Vec<_> = vanished.iter().map(|v| (v.id, v.posted_date, v.amount_cents)).collect();
        // Plaid says which pending charge a posted one was.
        let mut matches: HashMap<Uuid, String> = HashMap::new();
        for t in txns.iter().filter(|t| !t.pending) {
            if let Some(was) = t.raw.as_ref().and_then(|r| r["pending_transaction_id"].as_str())
                && let Some(p) = vanished.iter().find(|p| p.source_txn_id == was)
            {
                matches.insert(p.id, t.source_txn_id.clone());
            }
        }
        // Only a row that came after the pending one can be it.
        let rows: Vec<(String, NaiveDate, i64, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT source_txn_id, posted_date, amount_cents, payee_normalized, created_at FROM transactions
             WHERE account_id = $1 AND NOT pending AND merged_from IS NULL AND source_txn_id = ANY($2)",
        )
        .bind(account_id)
        .bind(&seen)
        .fetch_all(&mut *db)
        .await?;
        let stored: HashMap<&str, DateTime<Utc>> = rows.iter().map(|x| (x.0.as_str(), x.4)).collect();
        let first_seen: HashMap<Uuid, DateTime<Utc>> = vanished.iter().map(|v| (v.id, v.created_at)).collect();
        let taken: HashSet<String> = matches.values().cloned().collect();
        let left: Vec<_> = pending.iter().filter(|p| !matches.contains_key(&p.0)).copied().collect();
        let open: Vec<_> = posted_seen.iter().filter(|p| !taken.contains(&p.0)).cloned().collect();
        matches.extend(match_pending_to_posted(&left, &open, |p, s| stored.get(s) > first_seen.get(&p)));
        // The rest may have posted with another amount.
        let taken: HashSet<String> = matches.values().cloned().collect();
        let since = vanished.iter().map(|p| p.created_at).min().unwrap_or(now);
        let left: Vec<_> = vanished.iter().filter(|p| !matches.contains_key(&p.id)).map(|p| (p.id, p.posted_date, p.amount_cents, p.payee_normalized.as_str())).collect();
        let open: Vec<_> = rows.iter().filter(|x| x.4 > since && !taken.contains(&x.0)).map(|x| (x.0.clone(), x.1, x.2, x.3.as_str())).collect();
        matches.extend(match_changed_amounts(&left, &open));
        for p in &vanished {
            if let Some(posted_id) = matches.get(&p.id) {
                let to: Option<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE account_id = $1 AND source_txn_id = $2")
                    .bind(account_id)
                    .bind(posted_id)
                    .fetch_optional(&mut *db)
                    .await?;
                // Everything you set on it: category, kind, note, name, trip and splits.
                if let Some(to) = to {
                    super::dedupe::carry_edits(&mut *db, p.id, to).await?;
                }
            }
            // Either replaced by its posted version, or voided by the bank. Archive, then drop
            // it from the ledger so it isn't counted twice.
            let reason = if matches.contains_key(&p.id) { "replaced_by_posted" } else { "voided_by_provider" };
            archive(&mut *db, p.id, reason, matches.get(&p.id).map(String::as_str)).await?;
            sqlx::query("DELETE FROM transactions WHERE id = $1").bind(p.id).execute(&mut *db).await?;
            r.pending_resolved += 1;
        }
    }
    Ok(r)
}

/// Sources (Plaid's investment activity above all) now and then send a transaction again under a new id and stop sending
/// the old one. The row you had takes the new id over, with everything you set on it. Only when the source was asked about
/// that day and no longer lists the old id: two purchases that are really the same twice are both still listed.
/// Returns how many, and how many of those had only just been added.
async fn join_sent_again(db: &mut PgConnection, account: Uuid, source: &str, seen: &[String], from: NaiveDate, to: NaiveDate, now: DateTime<Utc>) -> sqlx::Result<(i64, i64)> {
    if seen.is_empty() {
        return Ok((0, 0));
    }
    // Rows that arrived in one sync are separate purchases. Newest first, so a twin that just came is taken before one you had.
    let pairs: Vec<(Uuid, DateTime<Utc>, Uuid, DateTime<Utc>)> = sqlx::query_as(
        "SELECT g.id, g.created_at, s.id, s.created_at FROM transactions g
         JOIN transactions s ON s.account_id = g.account_id AND s.source = g.source AND s.posted_date = g.posted_date
           AND s.amount_cents = g.amount_cents AND s.description_raw = g.description_raw AND s.created_at <> g.created_at
         WHERE g.account_id = $1 AND g.source = $2 AND g.posted_date BETWEEN $3 AND $4
           AND NOT g.pending AND NOT s.pending AND g.merged_from IS NULL AND s.merged_from IS NULL
           AND g.source_txn_id NOT LIKE 'by-hand:%' AND NOT (g.source_txn_id = ANY($5)) AND s.source_txn_id = ANY($5)
           AND coalesce(g.raw->>'transaction_datetime' = s.raw->>'transaction_datetime', true)
         ORDER BY s.created_at DESC, g.created_at, g.id, s.id",
    )
    .bind(account)
    .bind(source)
    .bind(from)
    .bind(to)
    .bind(seen)
    .fetch_all(&mut *db)
    .await?;
    // Postgres keeps microseconds.
    let just_came = |at: DateTime<Utc>| at.timestamp_micros() == now.timestamp_micros();
    let mut used: HashSet<Uuid> = HashSet::new();
    let (mut joined, mut new) = (0, 0);
    for (gone, gone_at, sent, sent_at) in pairs {
        if used.contains(&gone) || used.contains(&sent) {
            continue;
        }
        used.extend([gone, sent]);
        // The one you've had longest stays, under the id the source uses now.
        let (keep, drop) = if gone_at <= sent_at { (gone, sent) } else { (sent, gone) };
        super::dedupe::carry_edits(&mut *db, drop, keep).await?;
        let (sid, raw): (String, Option<serde_json::Value>) = sqlx::query_as("SELECT source_txn_id, raw FROM transactions WHERE id = $1").bind(sent).fetch_one(&mut *db).await?;
        sqlx::query(
            "UPDATE transactions k SET transfer_group_id = d.transfer_group_id, kind = CASE WHEN k.kind_locked THEN k.kind ELSE d.kind END
             FROM transactions d WHERE k.id = $1 AND d.id = $2 AND k.transfer_group_id IS NULL AND d.transfer_group_id IS NOT NULL",
        )
        .bind(keep)
        .bind(drop)
        .execute(&mut *db)
        .await?;
        if !just_came(sent_at) {
            archive(&mut *db, drop, "sent_again", Some(&sid)).await?;
        }
        sqlx::query("DELETE FROM transactions WHERE id = $1").bind(drop).execute(&mut *db).await?;
        sqlx::query("UPDATE transactions SET source_txn_id = $2, raw = $3, updated_at = now() WHERE id = $1").bind(keep).bind(&sid).bind(&raw).execute(&mut *db).await?;
        joined += 1;
        new += i64::from(just_came(sent_at));
    }
    Ok((joined, new))
}

/// Makes a transaction's splits add up again after its amount changed (a tip): the largest part takes the difference.
/// When that can't work (it would turn the part around) they're archived and removed, so you can split it again.
pub async fn refit_splits(db: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    let total: i64 = sqlx::query_scalar("SELECT amount_cents FROM transactions WHERE id = $1").bind(id).fetch_one(&mut *db).await?;
    let parts: Vec<(i32, i64)> = sqlx::query_as("SELECT position, amount_cents FROM transaction_splits WHERE transaction_id = $1 ORDER BY abs(amount_cents) DESC, position")
        .bind(id)
        .fetch_all(&mut *db)
        .await?;
    let Some((position, largest)) = parts.first().copied() else { return Ok(()) };
    let off = total - parts.iter().map(|p| p.1).sum::<i64>();
    if off == 0 {
        return Ok(());
    }
    if (largest + off).signum() == largest.signum() {
        sqlx::query("UPDATE transaction_splits SET amount_cents = amount_cents + $3 WHERE transaction_id = $1 AND position = $2").bind(id).bind(position).bind(off).execute(&mut *db).await?;
    } else {
        archive(&mut *db, id, "amount_changed_splits", None).await?;
        sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = $1").bind(id).execute(&mut *db).await?;
    }
    Ok(())
}

/// Copies a transaction row and its splits to `archived_transactions` (kept forever).
pub async fn archive(db: &mut PgConnection, id: Uuid, reason: &str, replaced_by: Option<&str>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO archived_transactions (transaction_id, account_id, reason, replaced_by_source_txn_id, row_data, splits)
         SELECT t.id, t.account_id, $2, $3, to_jsonb(t),
                coalesce((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.position) FROM transaction_splits s WHERE s.transaction_id = t.id), '[]'::jsonb)
         FROM transactions t WHERE t.id = $1",
    )
    .bind(id)
    .bind(reason)
    .bind(replaced_by)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_payoff_date_is_not_a_transaction() {
        assert!(super::is_just_a_date("09/19/2033"));
        assert!(!super::is_just_a_date("Payment 09/19/2033"));
        assert!(!super::is_just_a_date("Payment"));
    }

    use super::*;

    #[test]
    fn matches_vanished_pending_to_the_closest_posted_charge() {
        let d = |n| NaiveDate::from_ymd_opt(2026, 11, n).unwrap();
        let (p1, p2) = (Uuid::new_v4(), Uuid::new_v4());
        let pending = vec![(p1, d(1), -500), (p2, d(10), -900)];
        let posted = vec![("a".to_string(), d(3), -500), ("b".to_string(), d(2), -500), ("c".to_string(), d(20), -900)];
        let m = match_pending_to_posted(&pending, &posted, |_, _| true);
        assert_eq!(m.get(&p1).map(String::as_str), Some("b"));
        assert!(!m.contains_key(&p2));
    }
}
