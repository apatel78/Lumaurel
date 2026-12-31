//! A bank linked again at SimpleFIN (or a reset Plaid login) sends the same accounts under new ids. The account you had
//! takes the new id over and carries on: its name, history and everything you set stay, and nothing counts twice.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::dedupe::{self, TxnRow};
use super::txn_ingest::{archive, refit_splits, same_merchant};

/// Held while accounts are folded, so two runs can't do it at once.
const FOLD_LOCK: i64 = 0x6c75_6d5f_666f_6c64;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Seen {
    pub id: Uuid,
    pub connection_id: Uuid,
    pub institution: String,
    pub source_name: String,
    pub account_type: String,
    pub mask: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub duplicate_of: Option<Uuid>,
    /// You said it's an account of its own.
    pub not_duplicate: bool,
}

/// Whether `new` is `old` under another id: the same connection stopped sending one before it first sent the other, and
/// they have the same last four digits (or, without any, exactly the same name) at the same bank.
pub fn replaces(old: &Seen, new: &Seen) -> bool {
    if old.id == new.id || old.connection_id != new.connection_id || new.not_duplicate || new.last_seen_at <= old.last_seen_at {
        return false;
    }
    // An account is stored a little after its sync started, which is the time `last_seen_at` has: the margin keeps two
    // accounts that arrived together apart. Two already linked are the same one, once the source has dropped the older.
    let linked = old.duplicate_of == Some(new.id) || new.duplicate_of == Some(old.id);
    let gone = old.last_seen_at < new.created_at - chrono::Duration::minutes(5)
        || (linked && old.created_at < new.created_at && old.last_seen_at < new.last_seen_at - chrono::Duration::days(3));
    if !gone || !dedupe::same_institution(&old.institution, &new.institution) || !dedupe::compatible(&old.account_type, &new.account_type) {
        return false;
    }
    match (dedupe::last4(&old.source_name, old.mask.as_deref()), dedupe::last4(&new.source_name, new.mask.as_deref())) {
        (Some(a), Some(b)) => a == b,
        (None, None) => old.source_name.trim().eq_ignore_ascii_case(new.source_name.trim()),
        _ => false,
    }
}

/// The next (old, new) pair, earliest first. Left alone when more than one account fits.
pub fn next_pair(all: &[Seen]) -> Option<(Uuid, Uuid)> {
    let mut news: Vec<&Seen> = all.iter().collect();
    news.sort_by_key(|a| (a.created_at, a.id));
    for new in news {
        let olds: Vec<&Seen> = all.iter().filter(|o| replaces(o, new)).collect();
        let [old] = olds[..] else { continue };
        let rival = all.iter().any(|n| {
            n.id != new.id && replaces(old, n) && !replaces(new, n) && !replaces(n, new) && n.duplicate_of != Some(new.id) && new.duplicate_of != Some(n.id)
        });
        if !rival {
            return Some((old.id, new.id));
        }
    }
    None
}

/// Folds every account that came back under a new id into the one you had. Returns how many. Safe to repeat.
/// `dedupe::merge` has to follow, to pool the other source's copies again.
pub async fn fold(db: &mut PgConnection) -> sqlx::Result<u64> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(FOLD_LOCK).execute(&mut *tx).await?;
    let mut n = 0;
    loop {
        let all: Vec<Seen> = sqlx::query_as(
            "SELECT id, connection_id, institution, source_name, account_type, extra->>'mask' AS mask, created_at, last_seen_at, duplicate_of, not_duplicate
             FROM accounts WHERE connection_id IS NOT NULL AND last_seen_at IS NOT NULL AND NOT is_manual AND NOT pending_import ORDER BY id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let Some((old, new)) = next_pair(&all) else { break };
        // A sync writing to either is waited for.
        sqlx::query("SELECT 1 FROM accounts WHERE id IN ($1, $2) ORDER BY id FOR UPDATE").bind(old).bind(new).execute(&mut *tx).await?;
        fold_one(&mut tx, old, new).await?;
        tracing::info!(%old, %new, "an account came back under a new id; the one you had carries on");
        n += 1;
    }
    tx.commit().await?;
    Ok(n)
}

async fn fold_one(db: &mut PgConnection, old: Uuid, new: Uuid) -> sqlx::Result<()> {
    // What was pooled between the new one and other copies goes back first; `merge` pools it again into the old one.
    let mut linked: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE duplicate_of = $1").bind(new).fetch_all(&mut *db).await?;
    linked.extend(sqlx::query_scalar::<_, Option<Uuid>>("SELECT duplicate_of FROM accounts WHERE id = $1").bind(new).fetch_one(&mut *db).await?);
    for x in linked {
        dedupe::unmerge(&mut *db, x, new).await?;
    }
    fold_transactions(&mut *db, old, new).await?;

    // The new id's days are the source's latest word.
    sqlx::query(
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, available_cents, source, recorded_at)
         SELECT $1, as_of_date, balance_cents, available_cents, source, recorded_at FROM balance_snapshots WHERE account_id = $2 AND merged_from IS NULL
         ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents, available_cents = excluded.available_cents,
           source = excluded.source, recorded_at = excluded.recorded_at, merged_from = NULL",
    )
    .bind(old)
    .bind(new)
    .execute(&mut *db)
    .await?;
    for sql in [
        "DELETE FROM holding_snapshots h WHERE account_id = $1 AND EXISTS (SELECT 1 FROM holding_snapshots n WHERE n.account_id = $2 AND n.as_of_date = h.as_of_date)",
        "UPDATE holding_snapshots SET account_id = $1 WHERE account_id = $2",
        "INSERT INTO holding_costs (account_id, security_id, cost_cents, quantity, set_on)
         SELECT $1, security_id, cost_cents, quantity, set_on FROM holding_costs WHERE account_id = $2
         ON CONFLICT (account_id, security_id) DO UPDATE SET cost_cents = excluded.cost_cents, quantity = excluded.quantity, set_on = excluded.set_on
         WHERE excluded.set_on > holding_costs.set_on",
        "UPDATE csv_mappings m SET account_id = $1 WHERE account_id = $2 AND NOT EXISTS (SELECT 1 FROM csv_mappings x WHERE x.account_id = $1 AND x.kind = m.kind)",
        "UPDATE csv_imports SET account_id = $1 WHERE account_id = $2",
        "UPDATE archived_transactions SET account_id = $1 WHERE account_id = $2",
        "UPDATE category_rules SET account_id = $1 WHERE account_id = $2",
        "UPDATE recurring SET interest_account_id = $1 WHERE interest_account_id = $2 AND NOT EXISTS (SELECT 1 FROM recurring x WHERE x.interest_account_id = $1)",
        "UPDATE recurring SET loan_account_id = $1 WHERE loan_account_id = $2 AND NOT EXISTS (SELECT 1 FROM recurring x WHERE x.loan_account_id = $1)",
        "UPDATE contribution_totals t SET account_id = $1 WHERE account_id = $2 AND NOT EXISTS (SELECT 1 FROM contribution_totals x WHERE x.account_id = $1 AND x.year = t.year)",
        "DELETE FROM contribution_totals WHERE account_id = $2 AND account_id <> $1",
        "UPDATE accounts SET duplicate_of = $1 WHERE duplicate_of = $2 AND id <> $1",
        // Your settings: the old one's, then any you only put on the new one. One of the two hidden to stop the double count
        // stays counted once; one hidden before the new id came stays hidden.
        "UPDATE accounts o SET display_name = coalesce(o.display_name, n.display_name), interest_rate_bps = coalesce(o.interest_rate_bps, n.interest_rate_bps),
           monthly_payment_cents = coalesce(o.monthly_payment_cents, n.monthly_payment_cents),
           card_rewards = coalesce(o.card_rewards, n.card_rewards), tax_kind = coalesce(o.tax_kind, n.tax_kind), own_shares = coalesce(o.own_shares, n.own_shares),
           account_type = CASE WHEN n.type_locked AND NOT o.type_locked THEN n.account_type ELSE o.account_type END, type_locked = o.type_locked OR n.type_locked,
           duplicate_of = nullif(o.duplicate_of, n.id), closed_on = n.closed_on,
           hidden = CASE WHEN o.duplicate_of IS NULL THEN o.hidden AND (n.hidden OR n.created_at > now() - interval '10 minutes') ELSE o.duplicate_of <> n.id END
         FROM accounts n WHERE o.id = $1 AND n.id = $2",
    ] {
        sqlx::query(sql).bind(old).bind(new).execute(&mut *db).await?;
    }
    move_targets(&mut *db, old, new).await?;
    sqlx::query("DELETE FROM app_settings WHERE starts_with(key, 'lent:') AND strpos(key, $1::text) > 0").bind(new).execute(&mut *db).await?;

    // Two rows can't have one id, so the new one goes before the old one takes it over.
    let row: serde_json::Value = sqlx::query_scalar("DELETE FROM accounts WHERE id = $1 RETURNING to_jsonb(accounts)").bind(new).fetch_one(&mut *db).await?;
    sqlx::query(
        "UPDATE accounts o SET source_account_id = n.source_account_id, source_conn_id = n.source_conn_id, institution = n.institution, source_name = n.source_name,
           currency = n.currency, last_seen_at = n.last_seen_at, last_new_data_at = greatest(o.last_new_data_at, n.last_new_data_at),
           extra = coalesce(o.extra, '{}'::jsonb) || coalesce(n.extra, '{}'::jsonb)
         FROM jsonb_populate_record(NULL::accounts, $2) n WHERE o.id = $1",
    )
    .bind(old)
    .bind(row)
    .execute(&mut *db)
    .await?;
    Ok(())
}

type Row = (Uuid, String, NaiveDate, i64, String, bool, String);

async fn own_rows(db: &mut PgConnection, account: Uuid) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as(
        "SELECT id, source_txn_id, posted_date, amount_cents, description_raw, pending, payee_normalized FROM transactions
         WHERE account_id = $1 AND merged_from IS NULL ORDER BY posted_date, id",
    )
    .bind(account)
    .fetch_all(db)
    .await
}

/// Which of the old rows each new one is: the same id, then the same day, amount and text, then what a pending charge or
/// a reworded one turned into.
fn pair_rows(new: &[Row], old: &[Row]) -> HashMap<Uuid, Uuid> {
    let mut out: HashMap<Uuid, Uuid> = HashMap::new();
    let mut used: HashSet<Uuid> = HashSet::new();
    for exact in [(|n, o| n.1 == o.1) as fn(&Row, &Row) -> bool, |n, o| (n.2, n.3, &n.4) == (o.2, o.3, &o.4)] {
        for n in new {
            if out.contains_key(&n.0) {
                continue;
            }
            if let Some(o) = old.iter().find(|o| !used.contains(&o.0) && exact(n, o)) {
                out.insert(n.0, o.0);
                used.insert(o.0);
            }
        }
    }
    let row = |r: &Row| TxnRow { id: r.0, date: r.2, amount: r.3, pending: r.5, payee: r.6.clone() };
    let left: Vec<TxnRow> = new.iter().filter(|r| !out.contains_key(&r.0)).map(row).collect();
    let open: Vec<TxnRow> = old.iter().filter(|r| !used.contains(&r.0)).map(row).collect();
    let by_id: HashMap<Uuid, &TxnRow> = left.iter().chain(&open).map(|r| (r.id, r)).collect();
    for (n, o) in dedupe::same_transactions(&left, &open) {
        let (a, b) = (by_id[&n], by_id[&o]);
        // One source words a settled charge the same way each time: another merchant is another purchase.
        if a.pending || b.pending || same_merchant(&a.payee, &b.payee) {
            out.insert(n, o);
        }
    }
    out
}

async fn fold_transactions(db: &mut PgConnection, old: Uuid, new: Uuid) -> sqlx::Result<()> {
    let (theirs, ours) = (own_rows(&mut *db, new).await?, own_rows(&mut *db, old).await?);
    let pairs = pair_rows(&theirs, &ours);
    let (from, to): (Vec<Uuid>, Vec<Uuid>) = pairs.iter().unzip();
    // Only the few you changed need going over one by one.
    let edited: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT t.id FROM transactions t WHERE t.id = ANY($1) AND ({} OR t.review_ignored)", dedupe::EDITED)).bind(&from).fetch_all(&mut *db).await?;
    for n in edited {
        dedupe::carry_edits(&mut *db, n, pairs[&n]).await?;
    }
    // The rows you had stay, now under the ids their source will send from here on.
    sqlx::query(
        "UPDATE transactions o SET posted_date = n.posted_date, transacted_date = n.transacted_date, amount_cents = n.amount_cents, description_raw = n.description_raw,
           payee_raw = n.payee_raw, payee_normalized = n.payee_normalized, memo = n.memo, pending = n.pending, raw = n.raw, updated_at = now(),
           first_seen_at = least(o.first_seen_at, n.first_seen_at),
           category_id = CASE WHEN o.category_id IS NULL AND NOT o.category_locked THEN n.category_id ELSE o.category_id END,
           also_category_ids = CASE WHEN o.category_id IS NULL AND NOT o.category_locked THEN n.also_category_ids ELSE o.also_category_ids END,
           kind = CASE WHEN o.category_id IS NULL AND NOT o.category_locked AND NOT o.kind_locked THEN n.kind ELSE o.kind END,
           transfer_group_id = coalesce(o.transfer_group_id, n.transfer_group_id)
         FROM UNNEST($1::uuid[], $2::uuid[]) AS v(n, o) JOIN transactions n ON n.id = v.n WHERE o.id = v.o",
    )
    .bind(&from)
    .bind(&to)
    .execute(&mut *db)
    .await?;
    let split: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT transaction_id FROM transaction_splits WHERE transaction_id = ANY($1)").bind(&to).fetch_all(&mut *db).await?;
    for o in split {
        refit_splits(&mut *db, o).await?;
    }
    // A pending charge the source no longer sends under the new id was dropped by the bank. Nothing says so while the new
    // id has no transactions yet.
    let kept: HashSet<Uuid> = pairs.values().copied().collect();
    if !theirs.is_empty() {
        for p in ours.iter().filter(|r| r.5 && !kept.contains(&r.0)) {
            archive(&mut *db, p.0, "voided_by_provider", None).await?;
            sqlx::query("DELETE FROM transactions WHERE id = $1").bind(p.0).execute(&mut *db).await?;
        }
    }
    let ids: HashMap<Uuid, &str> = theirs.iter().map(|r| (r.0, r.1.as_str())).collect();
    let now: Vec<&str> = from.iter().map(|n| ids[n]).collect();
    sqlx::query("DELETE FROM transactions WHERE id = ANY($1)").bind(&from).execute(&mut *db).await?;
    // All at once, so two rows swapping ids don't trip over each other.
    sqlx::query("UPDATE transactions SET source_txn_id = 'fold:' || id WHERE id = ANY($1)").bind(&to).execute(&mut *db).await?;
    sqlx::query("UPDATE transactions t SET source_txn_id = v.sid FROM UNNEST($1::uuid[], $2::text[]) AS v(id, sid) WHERE t.id = v.id").bind(&to).bind(&now).execute(&mut *db).await?;
    // The rest are ones only the new id brought.
    sqlx::query("UPDATE transactions SET account_id = $1 WHERE account_id = $2 AND merged_from IS NULL").bind(old).bind(new).execute(db).await?;
    Ok(())
}

/// Rebalance targets saved for a choice of accounts that had the new one in it.
async fn move_targets(db: &mut PgConnection, old: Uuid, new: Uuid) -> sqlx::Result<()> {
    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM app_settings WHERE starts_with(key, 'rebalance:') AND strpos(key, $1::text) > 0").bind(new).fetch_all(&mut *db).await?;
    for key in keys {
        let mut ids: Vec<String> = key["rebalance:".len()..].split(',').map(|i| if i == new.to_string() { old.to_string() } else { i.to_string() }).collect();
        ids.sort();
        ids.dedup();
        sqlx::query("UPDATE app_settings SET key = $2 WHERE key = $1 AND NOT EXISTS (SELECT 1 FROM app_settings WHERE key = $2)")
            .bind(&key)
            .bind(format!("rebalance:{}", ids.join(",")))
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(id: u128, name: &str, first: i64, last: i64) -> Seen {
        let at = |d: i64| DateTime::from_timestamp(1_790_000_000 + d * 86_400, 0).unwrap();
        Seen {
            id: Uuid::from_u128(id),
            connection_id: Uuid::from_u128(99),
            institution: "Chase Bank".into(),
            source_name: name.into(),
            account_type: "credit_card".into(),
            mask: None,
            created_at: at(first) + chrono::Duration::seconds(35),
            last_seen_at: at(last),
            duplicate_of: None,
            not_duplicate: false,
        }
    }

    fn pair(all: &[Seen]) -> Option<(u128, u128)> {
        next_pair(all).map(|(o, n)| (o.as_u128(), n.as_u128()))
    }

    #[test]
    fn a_new_id_for_a_card_that_stopped_coming_replaces_it() {
        assert_eq!(pair(&[seen(1, "Sapphire (6101)", 0, 3), seen(2, "Sapphire Preferred (6101)", 5, 9)]), Some((1, 2)));
        // Without digits, only the very same name.
        assert_eq!(pair(&[seen(1, "Cash Account", 0, 3), seen(2, "Cash Account", 5, 9)]), Some((1, 2)));
        assert_eq!(pair(&[seen(1, "Cash Account", 0, 3), seen(2, "Investment Account", 5, 9)]), None);
        // Replaced twice: the earlier one first.
        assert_eq!(pair(&[seen(1, "A (6101)", 0, 3), seen(3, "A (6101)", 8, 9), seen(2, "A (6101)", 5, 7)]), Some((1, 2)));
    }

    #[test]
    fn different_accounts_are_left_alone() {
        assert_eq!(pair(&[seen(1, "Card (6101)", 0, 3), seen(2, "Card (6102)", 5, 9)]), None, "a new card number");
        assert_eq!(pair(&[seen(1, "Card (6101)", 0, 9), seen(2, "Card (6101)", 5, 9)]), None, "both still come");
        assert_eq!(pair(&[seen(1, "Savings", 0, 0), seen(2, "Savings", 0, 9)]), None, "both arrived in one sync");
        assert_eq!(pair(&[seen(1, "Savings", 0, 3), seen(2, "Savings", 5, 9), seen(3, "Savings", 5, 9)]), None, "either could be it");
        let mut other = seen(2, "Card (6101)", 5, 9);
        other.connection_id = Uuid::from_u128(98);
        assert_eq!(pair(&[seen(1, "Card (6101)", 0, 3), other]), None, "another connection");
        let mut told = seen(2, "Card (6101)", 5, 9);
        told.not_duplicate = true;
        assert_eq!(pair(&[seen(1, "Card (6101)", 0, 3), told]), None, "you said it isn't");
    }

    #[test]
    fn two_linked_logins_become_one_when_the_first_goes() {
        let mut second = seen(2, "Card (6101)", 5, 12);
        second.duplicate_of = Some(Uuid::from_u128(1));
        assert_eq!(pair(&[seen(1, "Card (6101)", 0, 11), second.clone()]), None);
        assert_eq!(pair(&[seen(1, "Card (6101)", 0, 7), second]), Some((1, 2)));
    }
}
