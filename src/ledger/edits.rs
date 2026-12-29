//! Your edits to transactions. Every change locks the transaction's category
//! so rules never overwrite it.

use chrono::NaiveDate;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::{classifier, engine};
use crate::models::settings;
use crate::util::pluralize;

pub const MAX_IDS: usize = 2000;
/// How many categories besides the main one.
pub const MAX_ALSO: usize = 10;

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
    if let (Some(from), Some(to)) = (from, to) {
        classifier::classify_edited(db, ids, from, to).await?;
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

/// Which other transactions follow a category you pick.
#[derive(Clone, Copy, PartialEq)]
pub enum Reach {
    /// None: the merchant's others, new ones too, are left for you to pick.
    Once,
    /// All of the payee's that you haven't filed yourself, through a rule.
    Always,
}

/// Sets one category on transactions (removing any splits). With Reach::Always,
/// also saves a rule for each payee (with the other categories a single one is in) and re-applies rules to all history; returns how many
/// others that moved, or None when no rule was saved. Call inside a transaction.
pub async fn set_category(db: &mut PgConnection, ids: &[Uuid], category_id: i64, reach: Reach) -> Result<Option<usize>, EditError> {
    let ctx = classifier::load_context(&mut *db).await?;
    let Some(cat) = ctx.categories.get(&category_id).filter(|c| !c.archived).cloned() else { return invalid("That category no longer exists") };
    let rows: Vec<(Uuid, i64, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT t.id, t.amount_cents, a.account_type, t.transfer_group_id
         FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE t.id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(&mut *db)
    .await?;
    if rows.is_empty() {
        return invalid("Transaction not found");
    }
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(ids).execute(&mut *db).await?;
    for (id, amount, account_type, group) in &rows {
        sqlx::query("UPDATE transactions SET category_id = $2, category_locked = true, category_once = true, kind = $3, transfer_group_id = $4, updated_at = now(),
                       also_category_ids = ARRAY(SELECT x.id FROM unnest(also_category_ids) WITH ORDINALITY AS x(id, n) JOIN categories c ON c.id = x.id
                                                 WHERE x.id <> $2 AND c.kind = $5 ORDER BY x.n) WHERE id = $1")
            .bind(id)
            .bind(cat.id)
            .bind(engine::derive_kind(Some(&cat), *amount, account_type, ""))
            .bind(if cat.kind == "transfer" { *group } else { None })
            .bind(&cat.kind)
            .execute(&mut *db)
            .await?;
    }
    let also: Option<Vec<i64>> = match ids {
        [id] if reach == Reach::Always => sqlx::query_scalar("SELECT also_category_ids FROM transactions WHERE id = $1").bind(id).fetch_optional(&mut *db).await?,
        _ => None,
    };
    if reach == Reach::Always && save_rules(&mut *db, ids, cat.id, also.as_deref()).await? {
        return Ok(Some(classifier::classify_range(&mut *db, None, None).await?.changed));
    }
    // Re-pair around the edit (e.g. the other side of an un-marked transfer).
    reclassify_around(&mut *db, ids).await?;
    Ok(None)
}

/// Leaves transactions without a category, and rules off them: you said none fits. Call inside a transaction.
pub async fn no_category(db: &mut PgConnection, ids: &[Uuid]) -> Result<(), EditError> {
    let rows: Vec<(Uuid, i64, String, String)> =
        sqlx::query_as("SELECT t.id, t.amount_cents, a.account_type, t.description_raw FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE t.id = ANY($1)")
            .bind(ids)
            .fetch_all(&mut *db)
            .await?;
    if rows.is_empty() {
        return invalid("Transaction not found");
    }
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(ids).execute(&mut *db).await?;
    for (id, amount, account_type, description) in &rows {
        sqlx::query(
            "UPDATE transactions SET category_id = NULL, category_locked = true, category_once = true, also_category_ids = '{}', kind = $2, transfer_group_id = NULL, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(engine::derive_kind(None, *amount, account_type, description))
        .execute(&mut *db)
        .await?;
    }
    reclassify_around(db, ids).await?;
    Ok(())
}

/// Where these ended up, in words: "3 transactions recategorized, 10 now uncategorized".
pub async fn where_to(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<String> {
    let none: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE id = ANY($1) AND category_id IS NULL").bind(ids).fetch_one(db).await?;
    let filed = ids.len() as i64 - none;
    Ok(match (filed, none) {
        (0, 0) => "No transactions changed".into(),
        (0, 1) => "1 transaction is now uncategorized".into(),
        (0, n) => format!("{n} transactions are now uncategorized"),
        (n, 0) => format!("{} recategorized", pluralize(n, "transaction")),
        (n, u) => format!("{} recategorized, {u} now uncategorized", pluralize(n, "transaction")),
    })
}

/// Saves a rule for each payee of these transactions, for new ones. `also`: the other categories it files them under;
/// None keeps the ones a rule already had that still fit its main one. Changes no transaction itself; returns
/// whether there was a payee to save one for. Call inside a transaction.
pub async fn save_rules(db: &mut PgConnection, ids: &[Uuid], category_id: i64, also: Option<&[i64]>) -> sqlx::Result<bool> {
    let payees: Vec<String> = sqlx::query_scalar("SELECT DISTINCT payee_normalized FROM transactions WHERE id = ANY($1) AND payee_normalized <> '' ORDER BY 1")
        .bind(ids)
        .fetch_all(&mut *db)
        .await?;
    for payee in &payees {
        let n = sqlx::query(
            "UPDATE category_rules SET set_category_id = $2, enabled = true,
               also_category_ids = ARRAY(SELECT x.id FROM unnest(coalesce($3, also_category_ids)) WITH ORDINALITY AS x(id, n) JOIN categories c ON c.id = x.id
                                         WHERE x.id <> $2 AND c.kind = (SELECT kind FROM categories WHERE id = $2) ORDER BY x.n)
             WHERE field = 'payee' AND match = 'equals' AND pattern = $1",
        )
            .bind(payee)
            .bind(category_id)
            .bind(also)
            .execute(&mut *db)
            .await?
            .rows_affected();
        if n == 0 {
            sqlx::query("INSERT INTO category_rules (field, match, pattern, set_category_id, also_category_ids) VALUES ('payee', 'equals', $1, $2, coalesce($3, '{}'))")
                .bind(payee)
                .bind(category_id)
                .bind(also)
                .execute(&mut *db)
                .await?;
        }
    }
    Ok(!payees.is_empty())
}

/// How many others from this merchant a rule can't move: they're one side of a matched transfer.
pub async fn matched_elsewhere(db: &mut PgConnection, id: Uuid, category_id: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM transactions t JOIN transactions me ON me.id = $1 AND me.payee_normalized = t.payee_normalized AND me.payee_normalized <> ''
         WHERE t.id <> $1 AND t.transfer_group_id IS NOT NULL AND t.category_id IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(category_id)
    .fetch_one(db)
    .await
}

/// Lets rules and earlier choices decide again for these transactions. Call inside a transaction.
pub async fn clear_category(db: &mut PgConnection, ids: &[Uuid]) -> Result<(), EditError> {
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ANY($1)").bind(ids).execute(&mut *db).await?;
    sqlx::query("UPDATE transactions SET category_locked = false, category_id = NULL, also_category_ids = '{}', updated_at = now() WHERE id = ANY($1)")
        .bind(ids)
        .execute(&mut *db)
        .await?;
    reclassify_around(db, ids).await?;
    Ok(())
}

/// Takes a split off and leaves the transaction in the category it had before it was split. Call inside a transaction.
pub async fn remove_split(db: &mut PgConnection, id: Uuid) -> Result<(), EditError> {
    let row: Option<(Option<i64>, i64, String, String)> = sqlx::query_as(
        "SELECT t.category_id, t.amount_cents, a.account_type, t.description_raw FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE t.id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    let Some((category, amount, account_type, description)) = row else { return invalid("Transaction not found") };
    if category.is_none() {
        return clear_category(db, &[id]).await;
    }
    let ctx = classifier::load_context(&mut *db).await?;
    let kind = engine::derive_kind(category.and_then(|c| ctx.categories.get(&c)), amount, &account_type, &description);
    sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = $1").bind(id).execute(&mut *db).await?;
    // Stays locked: you filed it by hand, or at least looked it over when you split it.
    sqlx::query("UPDATE transactions SET kind = $2, updated_at = now() WHERE id = $1").bind(id).bind(kind).execute(&mut *db).await?;
    reclassify_around(db, &[id]).await?;
    Ok(())
}

/// Settings key prefix of a change that can be taken back. Each change has its own, so Undo in one window can't
/// take back what another did since.
const UNDO: &str = "bulk_undo:";
const UNDO_RULES: &str = "bulk_undo_rules";
/// How many changes can still be taken back. Undo shows for seconds, so this only has to cover a few open windows.
const UNDO_KEPT: i64 = 10;

/// Notes the merchant rules a bulk change is about to save over (or add), so undoing it takes them back too.
pub async fn remember_rules(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<()> {
    let before: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_agg(jsonb_build_object('payee', p.payee, 'rule', r.id, 'category_id', r.set_category_id, 'also', r.also_category_ids, 'enabled', r.enabled))
         FROM (SELECT DISTINCT payee_normalized AS payee FROM transactions WHERE id = ANY($1) AND payee_normalized <> '') p
         LEFT JOIN category_rules r ON r.field = 'payee' AND r.match = 'equals' AND r.pattern = p.payee",
    )
    .bind(ids)
    .fetch_one(&mut *db)
    .await?;
    settings::set(db, UNDO_RULES, &serde_json::json!(before)).await
}

async fn undo_rules(db: &mut PgConnection, before: &serde_json::Value) -> sqlx::Result<()> {
    if !before.is_array() {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM category_rules r USING jsonb_to_recordset($1) AS b(payee text, rule bigint, after bigint, after_also bigint[])
         WHERE b.rule IS NULL AND r.set_category_id IS NOT DISTINCT FROM b.after AND r.also_category_ids = coalesce(b.after_also, r.also_category_ids) AND r.field = 'payee' AND r.match = 'equals' AND r.pattern = b.payee",
    )
    .bind(before)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE category_rules r SET set_category_id = b.category_id, enabled = b.enabled,
           also_category_ids = ARRAY(SELECT x.id FROM unnest(coalesce(b.also, '{}')) WITH ORDINALITY AS x(id, n) JOIN categories c ON c.id = x.id ORDER BY x.n)
         FROM jsonb_to_recordset($1) AS b(rule bigint, category_id bigint, also bigint[], enabled boolean, after bigint, after_also bigint[])
         WHERE r.id = b.rule AND r.set_category_id IS NOT DISTINCT FROM b.after AND r.also_category_ids = coalesce(b.after_also, r.also_category_ids) AND EXISTS (SELECT 1 FROM categories c WHERE c.id = b.category_id)",
    )
    .bind(before)
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Notes how everything is filed before a bulk change. Call keep_changes after it, in the same transaction.
pub async fn remember(db: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "CREATE TEMP TABLE bulk_before ON COMMIT DROP AS
         SELECT t.id, t.category_id, t.category_locked, t.category_once, t.kind, t.transfer_group_id, t.also_category_ids,
                coalesce((SELECT jsonb_agg(to_jsonb(s)) FROM transaction_splits s WHERE s.transaction_id = t.id), '[]') AS splits
         FROM transactions t",
    )
    .execute(db)
    .await?;
    Ok(())
}

/// How many you didn't pick stopped being transfers because their other half did. After `remember` and the change.
pub async fn unpaired(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM bulk_before b JOIN transactions t ON t.id = b.id
         WHERE b.kind = 'transfer' AND b.transfer_group_id IS NOT NULL AND t.kind <> 'transfer' AND t.id <> ALL($1)",
    )
    .bind(ids)
    .fetch_one(db)
    .await
}

/// Keeps what the change touched, so it can be taken back: the picked rows, and any that
/// were re-filed along with them (merchant memory, transfer pairs). Returns what `undo_bulk` takes to undo this one.
pub async fn keep_changes(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<Uuid> {
    keep(db, ids, serde_json::Value::Null).await
}

/// A rule as it's stored, for `keep_rule_change`. Ask before changing it.
pub async fn rule_row(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<serde_json::Value>> {
    sqlx::query_scalar("SELECT to_jsonb(r) FROM category_rules r WHERE id = $1").bind(id).fetch_optional(db).await
}

/// `keep_changes` for turning a rule on or off, or deleting it: undoing it brings the rule back too.
pub async fn keep_rule_change(db: &mut PgConnection, was: serde_json::Value, deleted: bool) -> sqlx::Result<Uuid> {
    keep(db, &[], serde_json::json!({ "was": was, "deleted": deleted })).await
}

async fn undo_rule(db: &mut PgConnection, change: &serde_json::Value) -> sqlx::Result<()> {
    if change["deleted"] == true {
        // Not beside one you've made for the same thing since, nor for a category or account that's gone.
        sqlx::query(
            "INSERT INTO category_rules SELECT r.* FROM jsonb_populate_record(NULL::category_rules, $1) r
             WHERE EXISTS (SELECT 1 FROM categories c WHERE c.id = r.set_category_id) AND (r.account_id IS NULL OR EXISTS (SELECT 1 FROM accounts a WHERE a.id = r.account_id))
               AND NOT EXISTS (SELECT 1 FROM category_rules x WHERE (x.field, x.match, x.pattern) = (r.field, r.match, r.pattern) AND x.account_id IS NOT DISTINCT FROM r.account_id
                                 AND x.amount_min_cents IS NOT DISTINCT FROM r.amount_min_cents AND x.amount_max_cents IS NOT DISTINCT FROM r.amount_max_cents)
             ON CONFLICT DO NOTHING",
        )
    } else {
        sqlx::query("UPDATE category_rules SET enabled = ($1->>'enabled')::boolean WHERE id = ($1->>'id')::bigint")
    }
    .bind(&change["was"])
    .execute(&mut *db)
    .await?;
    // Other categories deleted since stay gone.
    sqlx::query(
        "UPDATE category_rules r SET also_category_ids = ARRAY(SELECT x.id FROM unnest(r.also_category_ids) WITH ORDINALITY AS x(id, n) JOIN categories c ON c.id = x.id ORDER BY x.n)
         WHERE r.id = ($1->>'id')::bigint",
    )
    .bind(&change["was"])
    .execute(db)
    .await?;
    Ok(())
}

async fn keep(db: &mut PgConnection, ids: &[Uuid], rule: serde_json::Value) -> sqlx::Result<Uuid> {
    let before: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_agg(to_jsonb(b) || jsonb_build_object('after', jsonb_build_object('category_id', t.category_id, 'category_locked', t.category_locked, 'also', t.also_category_ids, 'splits',
           coalesce((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM transaction_splits s WHERE s.transaction_id = t.id), '[]'))))
         FROM bulk_before b JOIN transactions t ON t.id = b.id
         WHERE t.id = ANY($1)
           OR (t.category_id, t.also_category_ids, t.category_locked, t.kind, t.transfer_group_id) IS DISTINCT FROM (b.category_id, b.also_category_ids, b.category_locked, b.kind, b.transfer_group_id)",
    )
    .bind(ids)
    .fetch_one(&mut *db)
    .await?;
    let rules: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_agg(b || jsonb_build_object('after', r.set_category_id, 'after_also', r.also_category_ids))
         FROM jsonb_array_elements($1) b LEFT JOIN category_rules r ON r.field = 'payee' AND r.match = 'equals' AND r.pattern = b->>'payee' AND (b->>'rule' IS NULL OR r.id = (b->>'rule')::bigint)",
    )
    .bind(settings::get(&mut *db, UNDO_RULES).await?.filter(|v| v.is_array()).unwrap_or(serde_json::json!([])))
    .fetch_one(&mut *db)
    .await?;
    let change = Uuid::new_v4();
    // clock_timestamp: the latest is the latest even among changes in one transaction.
    sqlx::query("INSERT INTO app_settings (key, value, updated_at) VALUES ($1, $2, clock_timestamp())")
        .bind(format!("{UNDO}{change}"))
        .bind(serde_json::json!({ "rows": before, "rules": rules, "rule": rule }))
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "DELETE FROM app_settings WHERE key = $3 OR (key LIKE $1 || '%' AND key NOT IN
           (SELECT key FROM app_settings WHERE key LIKE $1 || '%' ORDER BY updated_at DESC LIMIT $2))",
    )
    .bind(UNDO)
    .bind(UNDO_KEPT)
    .bind(UNDO_RULES)
    .execute(&mut *db)
    .await?;
    Ok(change)
}

pub struct Undone {
    /// How many transactions went back.
    pub back: u64,
    /// How many were left alone: you've filed them differently since.
    pub left: u64,
    /// It was a change to a rule.
    pub rule: bool,
}

/// Puts a change back (the last one for None), except what you've filed differently since. Call inside a transaction.
pub async fn undo_bulk(db: &mut PgConnection, change: Option<Uuid>) -> Result<Undone, EditError> {
    let kept: Option<serde_json::Value> = sqlx::query_scalar(
        "DELETE FROM app_settings WHERE key = (SELECT key FROM app_settings WHERE key LIKE $1 || '%' AND ($2::text IS NULL OR key = $1 || $2) ORDER BY updated_at DESC LIMIT 1) RETURNING value",
    )
    .bind(UNDO)
    .bind(change.map(|c| c.to_string()))
    .fetch_optional(&mut *db)
    .await?;
    let Some(kept) = kept.filter(|v| v["rows"].is_array() || v["rule"].is_object()) else { return invalid("Nothing to undo") };
    // A rule that filed nothing has no rows.
    let before = if kept["rows"].is_array() { kept["rows"].clone() } else { serde_json::json!([]) };
    let restored: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE transactions t SET category_id = (SELECT c.id FROM categories c WHERE c.id = b.category_id), category_locked = b.category_locked, category_once = coalesce(b.category_once, false),
           kind = b.kind, transfer_group_id = b.transfer_group_id, also_category_ids = coalesce(b.also_category_ids, '{}'), updated_at = now()
         FROM jsonb_to_recordset($1) AS b(id uuid, category_id bigint, category_locked boolean, category_once boolean, kind text, transfer_group_id uuid, also_category_ids bigint[], after jsonb)
         WHERE t.id = b.id AND (b.after IS NULL OR b.after = jsonb_build_object('category_id', t.category_id, 'category_locked', t.category_locked, 'also', t.also_category_ids, 'splits',
           coalesce((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM transaction_splits s WHERE s.transaction_id = t.id), '[]')))
         RETURNING t.id",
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
    undo_rules(&mut *db, &kept["rules"]).await?;
    let rule = kept["rule"].is_object();
    if rule {
        undo_rule(&mut *db, &kept["rule"]).await?;
    }
    let all: Vec<Uuid> = before.as_array().into_iter().flatten().filter_map(|b| b["id"].as_str()?.parse().ok()).collect();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE id = ANY($1) AND id <> ALL($2)").bind(&all).bind(&restored).fetch_one(&mut *db).await?;
    if left > 0 {
        // One side of a transfer may have been filed as something else meanwhile.
        reclassify_around(&mut *db, &restored).await?;
    }
    Ok(Undone { back: restored.len() as u64, left: left as u64, rule })
}

/// The categories to file under besides `main`, without repeats: of its kind, and not too many. `had`: the ones it's in now.
pub fn check_also(ctx: &engine::Context, main: &engine::CategoryInfo, ids: &[i64], had: &[i64]) -> Result<Vec<i64>, EditError> {
    let mut also: Vec<i64> = vec![];
    for c in ids {
        // An archived category takes nothing new, but what's already in it can stay.
        if !ctx.categories.get(c).is_some_and(|x| x.kind == main.kind && (!x.archived || had.contains(c))) {
            return invalid("That category can't be added here");
        }
        if *c != main.id && !also.contains(c) {
            also.push(*c);
        }
    }
    if also.len() > MAX_ALSO {
        return invalid("At most 10 more categories");
    }
    Ok(also)
}

/// Ids from a form, with commas between. One that isn't a number is 0, which no category has.
pub fn id_list(text: &str) -> Vec<i64> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect()
}

/// `set_category` for many at once, and the other categories they all go under. `always` saves a rule per merchant for new
/// ones too, without touching the ones you didn't pick. Without `also`, each keeps its others that still fit. Call inside a transaction.
pub async fn set_categories(db: &mut PgConnection, ids: &[Uuid], category_id: i64, also: Option<&[i64]>, always: bool) -> Result<(), EditError> {
    set_category(&mut *db, ids, category_id, Reach::Once).await?;
    let also = match also {
        Some(also) => {
            let ctx = classifier::load_context(&mut *db).await?;
            let Some(main) = ctx.categories.get(&category_id) else { return invalid("That category no longer exists") };
            let also = check_also(&ctx, main, also, &[])?;
            sqlx::query("UPDATE transactions SET also_category_ids = $2 WHERE id = ANY($1)").bind(ids).bind(&also).execute(&mut *db).await?;
            Some(also)
        }
        None => None,
    };
    if always {
        save_rules(&mut *db, ids, category_id, also.as_deref()).await?;
    }
    Ok(())
}

/// Files a transaction under these categories as well as its main one, replacing the ones it had. They're of the main one's
/// kind. A rule can set them too; merchant memory only ever picks the main category. Returns the ones it had.
pub async fn set_also(db: &mut PgConnection, id: Uuid, ids: &[i64]) -> Result<Vec<i64>, EditError> {
    let row: Option<(Option<i64>, Vec<i64>, bool)> = sqlx::query_as(
        "SELECT category_id, also_category_ids, EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id) FROM transactions t WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    let Some((main, had, split)) = row else { return invalid("Transaction not found") };
    if split {
        return invalid("Each line of a split has its own category");
    }
    let ctx = classifier::load_context(&mut *db).await?;
    let Some(main) = main.and_then(|m| ctx.categories.get(&m)) else { return invalid("Pick its main category first") };
    let also = check_also(&ctx, main, ids, &had)?;
    // Locked, so nothing re-files it. If you hadn't picked the main one yourself, it still teaches nothing about the merchant.
    sqlx::query("UPDATE transactions SET also_category_ids = $2, category_once = category_once OR NOT category_locked, category_locked = true, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(&also)
        .execute(&mut *db)
        .await?;
    Ok(had)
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
    if lines.iter().enumerate().any(|(i, l)| lines[..i].iter().any(|x| x.category_id == l.category_id)) {
        return invalid("Pick a different category for each line");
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
    let kind = split_kind(amount, lines.iter().map(|l| ctx.categories.get(&l.category_id).map_or("expense", |c| c.kind.as_str())));
    // Its other categories stay noted, unused, for when the split is taken off.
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

/// A split transaction's kind follows its lines' categories: money in with a pay line is income; all transfer lines stay
/// a transfer (and keep their pair); anything else is a purchase or refund.
pub fn split_kind<'a>(amount: i64, lines: impl Iterator<Item = &'a str> + Clone) -> &'static str {
    if lines.clone().all(|k| k == "transfer") {
        "transfer"
    } else if amount > 0 && lines.clone().any(|k| k == "income") {
        "income"
    } else if amount > 0 {
        "refund"
    } else {
        "expense"
    }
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
