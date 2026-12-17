//! Your edits to transactions. Every change locks the transaction's category
//! so rules never overwrite it, and returns a snapshot that undoes it.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::{classifier, engine};

pub const MAX_IDS: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Db(#[from] sqlx::Error),
}

fn invalid<T>(m: &str) -> Result<T, EditError> {
    Err(EditError::Invalid(m.into()))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SplitSnap {
    pub amount_cents: i64,
    pub category_id: i64,
    pub note: Option<String>,
    pub position: i32,
}

/// Exactly how a transaction looked before an edit (category, kind, transfer pairing, splits).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snap {
    pub id: Uuid,
    pub category_id: Option<i64>,
    pub category_locked: bool,
    pub kind: String,
    pub transfer_group_id: Option<Uuid>,
    pub splits: Vec<SplitSnap>,
}

pub struct EditResult {
    pub undo: Vec<Snap>,
    pub rule_created: bool,
}

pub async fn snapshot(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<Vec<Snap>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let rows: Vec<(Uuid, Option<i64>, bool, String, Option<Uuid>)> =
        sqlx::query_as("SELECT id, category_id, category_locked, kind, transfer_group_id FROM transactions WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(&mut *db)
            .await?;
    let splits: Vec<(Uuid, i64, i64, Option<String>, i32)> = sqlx::query_as(
        "SELECT transaction_id, amount_cents, category_id, note, position FROM transaction_splits WHERE transaction_id = ANY($1) ORDER BY position",
    )
    .bind(ids)
    .fetch_all(&mut *db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, category_id, category_locked, kind, transfer_group_id)| Snap {
            id,
            category_id,
            category_locked,
            kind,
            transfer_group_id,
            splits: splits
                .iter()
                .filter(|s| s.0 == id)
                .map(|s| SplitSnap { amount_cents: s.1, category_id: s.2, note: s.3.clone(), position: s.4 })
                .collect(),
        })
        .collect())
}

pub async fn reclassify_around(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<()> {
    let (from, to): (Option<NaiveDate>, Option<NaiveDate>) =
        sqlx::query_as("SELECT min(posted_date), max(posted_date) FROM transactions WHERE id = ANY($1)").bind(ids).fetch_one(&mut *db).await?;
    if from.is_some() {
        classifier::classify_range(db, from, to).await?;
    }
    Ok(())
}

pub fn distinct(raw: &[String]) -> Result<Vec<Uuid>, EditError> {
    let mut out: Vec<Uuid> = vec![];
    for s in raw {
        if let Ok(id) = Uuid::parse_str(s.trim())
            && !out.contains(&id) {
                out.push(id);
            }
    }
    if out.is_empty() {
        return invalid("Nothing selected");
    }
    if out.len() > MAX_IDS {
        return invalid(&format!("Select at most {MAX_IDS} transactions"));
    }
    Ok(out)
}

/// Sets one category on transactions (removing any splits). With always_for_payee,
/// also saves a rule for each payee and re-applies rules to all history.
/// Call inside a transaction.
pub async fn set_category(db: &mut PgConnection, ids: &[Uuid], category_id: i64, always_for_payee: bool) -> Result<EditResult, EditError> {
    let ctx = classifier::load_context(&mut *db).await?;
    let Some(cat) = ctx.categories.get(&category_id).cloned() else { return invalid("That category no longer exists") };
    let undo = snapshot(&mut *db, ids).await?;
    let rows: Vec<(Uuid, i64, String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT t.id, t.amount_cents, t.payee_normalized, a.account_type, t.transfer_group_id
         FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE t.id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(&mut *db)
    .await?;
    if rows.is_empty() {
        return invalid("Transaction not found");
    }
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(ids).execute(&mut *db).await?;
    for (id, amount, _, account_type, group) in &rows {
        sqlx::query("UPDATE transactions SET category_id = $2, category_locked = true, kind = $3, transfer_group_id = $4, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(cat.id)
            .bind(engine::derive_kind(Some(&cat), *amount, account_type))
            .bind(if cat.kind == "transfer" { *group } else { None })
            .execute(&mut *db)
            .await?;
    }
    let mut rule_created = false;
    if always_for_payee {
        let payees: std::collections::BTreeSet<&String> = rows.iter().map(|r| &r.2).filter(|p| !p.is_empty()).collect();
        for payee in payees {
            let n = sqlx::query("UPDATE category_rules SET set_category_id = $2, enabled = true WHERE field = 'payee' AND match = 'equals' AND pattern = $1")
                .bind(payee)
                .bind(cat.id)
                .execute(&mut *db)
                .await?
                .rows_affected();
            if n == 0 {
                sqlx::query("INSERT INTO category_rules (field, match, pattern, set_category_id) VALUES ('payee', 'equals', $1, $2)")
                    .bind(payee)
                    .bind(cat.id)
                    .execute(&mut *db)
                    .await?;
            }
            rule_created = true;
        }
        classifier::classify_range(&mut *db, None, None).await?;
    } else {
        // Re-pair around the edit (e.g. the other side of an un-marked transfer).
        reclassify_around(&mut *db, ids).await?;
    }
    Ok(EditResult { undo, rule_created })
}

/// Restores transactions exactly as an edit found them. Call inside a transaction.
pub async fn restore(db: &mut PgConnection, snaps: &[Snap]) -> sqlx::Result<()> {
    if snaps.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = snaps.iter().map(|s| s.id).collect();
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(&ids).execute(&mut *db).await?;
    for s in snaps {
        sqlx::query("UPDATE transactions SET category_id = $2, category_locked = $3, kind = $4, transfer_group_id = $5, updated_at = now() WHERE id = $1")
            .bind(s.id)
            .bind(s.category_id)
            .bind(s.category_locked)
            .bind(&s.kind)
            .bind(s.transfer_group_id)
            .execute(&mut *db)
            .await?;
        for p in &s.splits {
            sqlx::query("INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, note, position) VALUES ($1, $2, $3, $4, $5)")
                .bind(s.id)
                .bind(p.amount_cents)
                .bind(p.category_id)
                .bind(&p.note)
                .bind(p.position)
                .execute(&mut *db)
                .await?;
        }
    }
    reclassify_around(db, &ids).await
}

/// Lets rules and merchant memory decide again for these transactions. Call inside a transaction.
pub async fn clear_category(db: &mut PgConnection, ids: &[Uuid]) -> Result<EditResult, EditError> {
    let undo = snapshot(&mut *db, ids).await?;
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(ids).execute(&mut *db).await?;
    sqlx::query("UPDATE transactions SET category_locked = false, category_id = NULL, updated_at = now() WHERE id = ANY($1)")
        .bind(ids)
        .execute(&mut *db)
        .await?;
    reclassify_around(db, ids).await?;
    Ok(EditResult { undo, rule_created: false })
}

pub struct SplitLine {
    pub category_id: i64,
    pub amount_cents: i64,
    pub note: Option<String>,
}

/// Replaces a transaction's splits; they must add up exactly. Call inside a transaction.
pub async fn save_splits(db: &mut PgConnection, id: Uuid, lines: &[SplitLine]) -> Result<EditResult, EditError> {
    if lines.len() < 2 {
        return invalid("A split needs at least two lines");
    }
    if lines.len() > 20 {
        return invalid("At most 20 lines");
    }
    let Some(amount): Option<i64> = sqlx::query_scalar("SELECT amount_cents FROM transactions WHERE id = $1").bind(id).fetch_optional(&mut *db).await?
    else {
        return invalid("Transaction not found");
    };
    if lines.iter().map(|l| l.amount_cents).sum::<i64>() != amount {
        return invalid("Split lines must add up to the transaction amount");
    }
    if lines.iter().any(|l| l.amount_cents == 0) {
        return invalid("Each line needs an amount");
    }
    let ctx = classifier::load_context(&mut *db).await?;
    if lines.iter().any(|l| !ctx.categories.contains_key(&l.category_id)) {
        return invalid("Pick a category for each line");
    }
    let undo = snapshot(&mut *db, &[id]).await?;
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = $1").bind(id).execute(&mut *db).await?;
    for (i, l) in lines.iter().enumerate() {
        sqlx::query("INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, note, position) VALUES ($1, $2, $3, $4, $5)")
            .bind(id)
            .bind(l.amount_cents)
            .bind(l.category_id)
            .bind(l.note.as_ref().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()))
            .bind(i as i32)
            .execute(&mut *db)
            .await?;
    }
    sqlx::query("UPDATE transactions SET category_locked = true, transfer_group_id = NULL, kind = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(if amount > 0 { "refund" } else { "expense" })
        .execute(&mut *db)
        .await?;
    Ok(EditResult { undo, rule_created: false })
}

pub async fn set_note(db: &mut PgConnection, id: Uuid, note: &str) -> Result<(), EditError> {
    let n: String = note.trim().chars().take(500).collect();
    let done = sqlx::query("UPDATE transactions SET note = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(if n.is_empty() { None } else { Some(n) })
        .execute(db)
        .await?
        .rows_affected();
    if done == 0 { invalid("Transaction not found") } else { Ok(()) }
}
