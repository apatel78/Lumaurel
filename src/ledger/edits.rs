//! Your edits to transactions. Every change locks the transaction's category
//! so rules never overwrite it.

use chrono::NaiveDate;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::{classifier, engine};
use crate::models::settings;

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
/// also saves a rule for each payee and re-applies rules to all history; returns
/// whether a rule was saved. Call inside a transaction.
pub async fn set_category(db: &mut PgConnection, ids: &[Uuid], category_id: i64, always_for_payee: bool) -> Result<bool, EditError> {
    let ctx = classifier::load_context(&mut *db).await?;
    let Some(cat) = ctx.categories.get(&category_id).filter(|c| !c.archived).cloned() else { return invalid("That category no longer exists") };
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
            .bind(engine::derive_kind(Some(&cat), *amount, account_type, ""))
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
    Ok(rule_created)
}

/// Lets rules and merchant memory decide again for these transactions. Call inside a transaction.
pub async fn clear_category(db: &mut PgConnection, ids: &[Uuid]) -> Result<(), EditError> {
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(ids).execute(&mut *db).await?;
    sqlx::query("UPDATE transactions SET category_locked = false, category_id = NULL, updated_at = now() WHERE id = ANY($1)")
        .bind(ids)
        .execute(&mut *db)
        .await?;
    reclassify_around(db, ids).await?;
    Ok(())
}

const BULK_UNDO: &str = "bulk_undo";

/// Notes how everything is filed before a bulk change. Call keep_changes after it, in the same transaction.
pub async fn remember(db: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "CREATE TEMP TABLE bulk_before ON COMMIT DROP AS
         SELECT t.id, t.category_id, t.category_locked, t.kind, t.transfer_group_id,
                coalesce((SELECT jsonb_agg(to_jsonb(s)) FROM transaction_splits s WHERE s.transaction_id = t.id), '[]') AS splits
         FROM transactions t",
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Keeps what the change touched, so it can be taken back: the picked rows, and any that
/// were re-filed along with them (merchant memory, transfer pairs).
pub async fn keep_changes(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<()> {
    let before: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_agg(to_jsonb(b)) FROM bulk_before b JOIN transactions t ON t.id = b.id
         WHERE t.id = ANY($1)
           OR (t.category_id, t.category_locked, t.kind, t.transfer_group_id) IS DISTINCT FROM (b.category_id, b.category_locked, b.kind, b.transfer_group_id)",
    )
    .bind(ids)
    .fetch_one(&mut *db)
    .await?;
    settings::set(db, BULK_UNDO, &serde_json::json!(before)).await
}

/// Puts the last bulk change back. Returns how many transactions that was. Call inside a transaction.
pub async fn undo_bulk(db: &mut PgConnection) -> Result<u64, EditError> {
    let Some(before) = settings::get(db, BULK_UNDO).await?.filter(|v| v.is_array()) else { return invalid("Nothing to undo") };
    let restored: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE transactions t SET category_id = (SELECT c.id FROM categories c WHERE c.id = b.category_id), category_locked = b.category_locked,
           kind = b.kind, transfer_group_id = b.transfer_group_id, updated_at = now()
         FROM jsonb_to_recordset($1) AS b(id uuid, category_id bigint, category_locked boolean, kind text, transfer_group_id uuid)
         WHERE t.id = b.id RETURNING t.id",
    )
    .bind(&before)
    .fetch_all(&mut *db)
    .await?;
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(&restored).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO transaction_splits
         SELECT s.* FROM jsonb_to_recordset($1) AS b(id uuid, splits jsonb), jsonb_populate_recordset(NULL::transaction_splits, b.splits) s
         WHERE b.id = ANY($2)",
    )
    .bind(&before)
    .bind(&restored)
    .execute(&mut *db)
    .await?;
    settings::set(db, BULK_UNDO, &serde_json::json!(null)).await?;
    Ok(restored.len() as u64)
}

pub struct SplitLine {
    pub category_id: i64,
    pub amount_cents: i64,
    pub note: Option<String>,
}

/// Replaces a transaction's splits; they must add up exactly. Call inside a transaction.
pub async fn save_splits(db: &mut PgConnection, id: Uuid, lines: &[SplitLine]) -> Result<(), EditError> {
    if lines.len() < 2 {
        return invalid("A split needs at least two lines");
    }
    if lines.len() > 20 {
        return invalid("At most 20 lines");
    }
    // FOR UPDATE: two saves of the same split (a double-click) take turns instead of both adding lines.
    let Some(amount): Option<i64> =
        sqlx::query_scalar("SELECT amount_cents FROM transactions WHERE id = $1 FOR UPDATE").bind(id).fetch_optional(&mut *db).await?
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
    // An archived category takes nothing new, but what's already in it can stay.
    let had: Vec<i64> = sqlx::query_scalar(
        "SELECT category_id FROM transactions WHERE id = $1 AND category_id IS NOT NULL
         UNION SELECT category_id FROM transaction_splits WHERE transaction_id = $1 AND category_id IS NOT NULL",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    if lines.iter().any(|l| !ctx.categories.get(&l.category_id).is_some_and(|c| !c.archived || had.contains(&l.category_id))) {
        return invalid("Pick a category for each line");
    }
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
    // The transaction's kind follows its lines: money in with a pay line is income; all
    // transfer lines stay a transfer (and keep their pair); anything else is a purchase or refund.
    let kind_of = |l: &SplitLine| ctx.categories.get(&l.category_id).map(|c| c.kind.as_str()).unwrap_or("expense");
    let kind = if lines.iter().all(|l| kind_of(l) == "transfer") {
        "transfer"
    } else if amount > 0 && lines.iter().any(|l| kind_of(l) == "income") {
        "income"
    } else if amount > 0 {
        "refund"
    } else {
        "expense"
    };
    sqlx::query(
        "UPDATE transactions SET category_locked = true, kind = $2, updated_at = now(),
           transfer_group_id = CASE WHEN $2 = 'transfer' THEN transfer_group_id END WHERE id = $1",
    )
    .bind(id)
    .bind(kind)
    .execute(&mut *db)
    .await?;
    Ok(())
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
