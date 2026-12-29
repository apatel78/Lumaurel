//! Runs the Engine over stored transactions and writes back only what changed.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use sqlx::PgConnection;
use uuid::Uuid;

use super::engine::{self, CategoryInfo, Context, Rule, Txn};

/// Every rule, or just one.
async fn load_rules(db: &mut PgConnection, only: Option<i64>) -> sqlx::Result<Vec<Rule>> {
    #[derive(sqlx::FromRow)]
    struct RuleRow {
        id: i64,
        priority: i32,
        field: String,
        r#match: String,
        pattern: String,
        account_id: Option<Uuid>,
        amount_min_cents: Option<i64>,
        amount_max_cents: Option<i64>,
        set_category_id: i64,
        also_category_ids: Vec<i64>,
        enabled: bool,
    }
    let rules: Vec<RuleRow> = sqlx::query_as(
        "SELECT id, priority, field, match, pattern, account_id, amount_min_cents, amount_max_cents, set_category_id, also_category_ids, enabled FROM category_rules WHERE $1::bigint IS NULL OR id = $1",
    )
    .bind(only)
    .fetch_all(&mut *db)
    .await?;
    Ok(rules
        .into_iter()
        .map(|r| Rule {
            id: r.id,
            priority: r.priority,
            field: r.field,
            match_: r.r#match,
            pattern: r.pattern,
            account_id: r.account_id,
            amount_min_cents: r.amount_min_cents,
            amount_max_cents: r.amount_max_cents,
            set_category_id: r.set_category_id,
            also: r.also_category_ids,
            enabled: r.enabled,
        })
        .collect())
}

/// A rule as it is now. Ask before changing it, for classify_after_rule.
pub async fn rule(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<Rule>> {
    Ok(load_rules(db, Some(id)).await?.pop())
}

pub async fn load_context(db: &mut PgConnection) -> sqlx::Result<Context> {
    let cats: Vec<(i64, Option<String>, String, bool)> =
        sqlx::query_as("SELECT id, key, kind, archived FROM categories").fetch_all(&mut *db).await?;
    let archived: HashMap<i64, bool> = cats.iter().map(|c| (c.0, c.3)).collect();
    let categories = cats.into_iter().map(|(id, key, kind, archived)| (id, CategoryInfo { id, key, kind, archived })).collect();
    // A rule that points at an archived category stops applying.
    let rules = load_rules(&mut *db, None).await?.into_iter().filter(|r| !archived.get(&r.set_category_id).copied().unwrap_or(false)).collect();
    let memory: Vec<(String, i64)> = sqlx::query_as(
        "SELECT DISTINCT ON (t.payee_normalized) t.payee_normalized, t.category_id
         FROM transactions t
         WHERE t.category_locked AND NOT t.category_once AND t.category_id IS NOT NULL AND t.payee_normalized <> ''
           AND NOT EXISTS (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id)
         ORDER BY t.payee_normalized, t.updated_at DESC",
    )
    .fetch_all(&mut *db)
    .await?;
    let sources: Vec<(String, i64)> =
        sqlx::query_as("SELECT payee_normalized, category_id FROM income_sources WHERE status = 'confirmed' AND category_id IS NOT NULL")
            .fetch_all(&mut *db)
            .await?;
    let own: Vec<(Uuid, String, bool, NaiveDate)> = sqlx::query_as(
        "SELECT a.id, a.institution, a.account_type = 'credit_card', min(t.posted_date) FROM accounts a JOIN transactions t ON t.account_id = a.id
         WHERE a.duplicate_of IS NULL AND a.account_type NOT IN ('checking', 'loan', 'other') GROUP BY 1, 2, 3",
    )
    .fetch_all(&mut *db)
    .await?;
    let mut ctx = Context::new(categories, rules, memory.into_iter().collect(), sources.into_iter().collect());
    ctx.own = own.into_iter().map(|(id, institution, card, since)| engine::OwnAccount { id, institution, card, since }).collect();
    Ok(ctx)
}

#[derive(Debug, Default)]
pub struct Stats {
    pub changed: usize,
    pub by_rule: HashMap<i64, i64>,
    pub changed_ids: Vec<Uuid>,
}

/// Re-runs transfer matching, categorization and kind tagging for
/// transactions in [from, to] (None = all history). Locked categories and
/// splits are respected. Call inside the caller's database transaction.
pub async fn classify_range(db: &mut PgConnection, from: Option<NaiveDate>, to: Option<NaiveDate>) -> sqlx::Result<Stats> {
    let ctx = load_context(&mut *db).await?;
    classify(db, from, to, &ctx, None).await
}

/// After you edit these: only they change, and the other side of any transfer they were or are now part of.
pub async fn classify_edited(db: &mut PgConnection, ids: &[Uuid], from: NaiveDate, to: NaiveDate) -> sqlx::Result<Stats> {
    let ctx = load_context(&mut *db).await?;
    classify(db, Some(from), Some(to), &ctx, Some(ids)).await
}

/// All of history after a rule was changed, turned off or deleted. `released`: how it was before.
pub async fn classify_after_rule(db: &mut PgConnection, released: Option<Rule>) -> sqlx::Result<Stats> {
    let mut ctx = load_context(&mut *db).await?;
    ctx.released = released;
    classify(db, None, None, &ctx, None).await
}

async fn classify(db: &mut PgConnection, from: Option<NaiveDate>, to: Option<NaiveDate>, ctx: &Context, edited: Option<&[Uuid]>) -> sqlx::Result<Stats> {
    let f = from.map(|d| d - Duration::days(engine::TRANSFER_WINDOW_DAYS));
    let t = to.map(|d| d + Duration::days(engine::TRANSFER_WINDOW_DAYS));
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        account_id: Uuid,
        account_type: String,
        amount_cents: i64,
        posted_date: NaiveDate,
        description_raw: String,
        payee_normalized: String,
        memo: Option<String>,
        category_id: Option<i64>,
        also_category_ids: Vec<i64>,
        category_locked: bool,
        transfer_group_id: Option<Uuid>,
        kind: String,
        splits: Vec<String>,
        fresh: bool,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT t.id, t.account_id, a.account_type, t.amount_cents, t.posted_date, t.description_raw, t.payee_normalized, t.memo,
                t.category_id, t.also_category_ids, t.category_locked, t.transfer_group_id, t.kind,
                ARRAY(SELECT coalesce(sc.kind, 'expense') FROM transaction_splits s LEFT JOIN categories sc ON sc.id = s.category_id WHERE s.transaction_id = t.id) AS splits,
                -- Stored in this same database transaction: a sync or an import that is still running.
                (t.created_at >= now() OR t.id = ANY($3)) AS fresh
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE a.duplicate_of IS NULL AND ($1::date IS NULL OR t.posted_date >= $1) AND ($2::date IS NULL OR t.posted_date <= $2)",
    )
    .bind(f)
    .bind(t)
    .bind(edited.unwrap_or_default())
    .fetch_all(&mut *db)
    .await?;
    let kinds: HashMap<Uuid, String> = rows.iter().map(|r| (r.id, r.kind.clone())).collect();
    let txns: Vec<Txn> = rows
        .into_iter()
        .map(|r| Txn {
            id: r.id,
            account_id: r.account_id,
            account_type: r.account_type,
            amount_cents: r.amount_cents,
            posted_date: r.posted_date,
            description_raw: r.description_raw,
            payee_normalized: r.payee_normalized,
            memo: r.memo,
            category_id: r.category_id,
            also: r.also_category_ids,
            category_locked: r.category_locked,
            transfer_group_id: r.transfer_group_id,
            splits: r.splits,
            fresh: r.fresh,
        })
        .collect();
    let result = engine::classify_batch(&txns, ctx, &mut Uuid::new_v4);
    let mut stats = Stats::default();
    let (mut ids, mut cats, mut alsos, mut ks, mut groups) = (vec![], vec![], vec![], vec![], vec![]);
    for txn in &txns {
        let Some(c) = result.get(&txn.id) else { continue };
        if let Some(rid) = c.rule_id {
            *stats.by_rule.entry(rid).or_insert(0) += 1;
        }
        if edited.is_some_and(|ids| !ids.contains(&txn.id)) && c.transfer_group_id == txn.transfer_group_id {
            continue;
        }
        if c.category_id != txn.category_id || c.also != txn.also || Some(&c.kind) != kinds.get(&txn.id) || c.transfer_group_id != txn.transfer_group_id {
            ids.push(txn.id);
            cats.push(c.category_id);
            // As text: unnest would flatten a list of lists.
            alsos.push(format!("{{{}}}", c.also.iter().map(i64::to_string).collect::<Vec<_>>().join(",")));
            ks.push(c.kind.clone());
            groups.push(c.transfer_group_id);
        }
    }
    stats.changed = ids.len();
    stats.changed_ids = ids.clone();
    for chunk in (0..ids.len()).collect::<Vec<_>>().chunks(1000) {
        let (a, b) = (chunk[0], chunk[chunk.len() - 1] + 1);
        sqlx::query(
            "UPDATE transactions t SET category_id = v.cat, also_category_ids = v.also::bigint[], kind = v.kind, transfer_group_id = v.grp, updated_at = now()
             FROM UNNEST($1::uuid[], $2::bigint[], $3::text[], $4::uuid[], $5::text[]) AS v(id, cat, kind, grp, also) WHERE t.id = v.id",
        )
        .bind(&ids[a..b])
        .bind(&cats[a..b])
        .bind(&ks[a..b])
        .bind(&groups[a..b])
        .bind(&alsos[a..b])
        .execute(&mut *db)
        .await?;
    }
    if from.is_none() && to.is_none() {
        // Full runs refresh each rule's match count.
        sqlx::query("UPDATE category_rules SET match_count = 0").execute(&mut *db).await?;
        for (id, n) in &stats.by_rule {
            sqlx::query("UPDATE category_rules SET match_count = $2 WHERE id = $1").bind(id).bind(*n as i32).execute(&mut *db).await?;
        }
    }
    Ok(stats)
}

/// Transactions "To review" lists: not yet categorized, and not ignored.
pub async fn uncategorized_count(db: &mut PgConnection) -> sqlx::Result<i64> {
    use crate::ledger::search::{IGNORED, UNCATEGORIZED};
    sqlx::query_scalar(&format!(
        "SELECT count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE NOT a.hidden {UNCATEGORIZED} AND NOT {IGNORED}"
    ))
    .fetch_one(db)
    .await
}
