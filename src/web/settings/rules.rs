//! Categorization rule form endpoints the React app posts to.

use axum::extract::{Path, State};
use axum::Form;
use serde::Deserialize;
use chrono::NaiveDate;
use uuid::Uuid;
use axum::response::IntoResponse;

use crate::web::core::*;
use crate::categorize::{classifier, engine};
use crate::ledger::edits;
use crate::web::transactions::undoable_reply;
use crate::state::AppState;
use crate::util::pluralize;
use crate::money;

pub const RULE_FIELDS: [(&str, &str); 3] = [("payee", "Merchant name"), ("description", "Bank text"), ("memo", "Memo")];
pub const RULE_MATCHES: [(&str, &str); 4] = [("contains", "contains"), ("equals", "is exactly"), ("starts_with", "starts with"), ("regex", "matches regex")];

#[derive(Clone, Default, Deserialize)]
pub struct RuleForm {
    field: Option<String>,
    r#match: Option<String>,
    pattern: Option<String>,
    set_category_id: Option<String>,
    /// The other categories it files under, ids with commas between. Left out: the ones it had.
    also: Option<String>,
    account_id: Option<String>,
    amount_min: Option<String>,
    amount_max: Option<String>,
    priority: Option<String>,
    enabled: Option<String>,
    /// Only count what saving would change.
    preview: Option<String>,
}

struct ValidRule {
    field: String,
    r#match: String,
    pattern: String,
    set_category_id: i64,
    account_id: Option<Uuid>,
    amount_min: Option<i64>,
    amount_max: Option<i64>,
    priority: i32,
    enabled: bool,
}

fn validate_rule(f: &RuleForm) -> Result<ValidRule, String> {
    let text = |v: &Option<String>| v.as_deref().unwrap_or_default().to_string();
    let (field, match_type) = (text(&f.field), text(&f.r#match));
    if !RULE_FIELDS.iter().any(|(v, _)| *v == field) {
        return Err("Pick a field".into());
    }
    if !RULE_MATCHES.iter().any(|(v, _)| *v == match_type) {
        return Err("Pick a match type".into());
    }
    let mut pattern = text(&f.pattern).trim().to_string();
    if match_type != "regex" {
        pattern = pattern.to_uppercase();
    }
    if pattern.is_empty() {
        return Err("Enter text to match".into());
    }
    if pattern.chars().count() > 200 {
        return Err("Too long (200 max)".into());
    }
    if match_type == "regex"
        && let Some(e) = engine::validate_regex(&pattern) {
            return Err(e);
        }
    let Ok(set_category_id) = text(&f.set_category_id).parse::<i64>() else { return Err("Pick a category".into()) };
    let dollars = |s: &str| -> Result<Option<i64>, String> {
        if s.trim().is_empty() { Ok(None) } else { money::parse_dollars(s).map(|c| Some(c.abs())).map_err(|_| "Amounts are dollars, like 25 or 9.99".to_string()) }
    };
    let amount_min = dollars(&text(&f.amount_min))?;
    let amount_max = dollars(&text(&f.amount_max))?;
    if let (Some(a), Some(b)) = (amount_min, amount_max)
        && a > b {
            return Err("Max is below min".into());
        }
    let priority = text(&f.priority);
    let priority = if priority.trim().is_empty() { 100 } else { priority.trim().parse::<i32>().map_err(|_| "Priority is 0 to 10000".to_string())? };
    if !(0..=10_000).contains(&priority) {
        return Err("Priority is 0 to 10000".into());
    }
    Ok(ValidRule {
        field,
        r#match: match_type,
        pattern,
        set_category_id,
        account_id: Uuid::parse_str(text(&f.account_id).trim()).ok(),
        amount_min,
        amount_max,
        priority,
        // A checkbox: present and not "0".
        enabled: f.enabled.as_deref().is_some_and(|v| v != "0"),
    })
}

async fn save_rule(st: &AppState, ctx: &Ctx, id: Option<i64>, form: RuleForm) -> Res {
    let v = match validate_rule(&form) {
        Ok(v) => v,
        Err(e) => return Ok(ctx.redirect_alert("/settings/rules", &e)),
    };
    let mut tx = st.db.begin().await?;
    let released = match id {
        Some(id) => classifier::rule(&mut tx, id).await?,
        None => None,
    };
    let had = released.as_ref().map(|r| r.also.clone()).unwrap_or_default();
    let cats = classifier::load_context(&mut tx).await?;
    let Some(main) = cats.categories.get(&v.set_category_id) else { return Ok(ctx.redirect_alert("/settings/rules", "Pick a category")) };
    let also = match &form.also {
        Some(also) => edits::id_list(also),
        None => had.iter().copied().filter(|id| cats.categories.get(id).is_some_and(|c| c.kind == main.kind)).collect(),
    };
    let also = match edits::check_also(&cats, main, &also, &had) {
        Ok(also) => also,
        Err(e) => return Ok(ctx.redirect_alert("/settings/rules", &e.to_string())),
    };
    // Anything a re-sort would change anyway isn't this rule's doing.
    classifier::classify_range(&mut tx, None, None).await?;
    let q = match id {
        Some(_) => "UPDATE category_rules SET field = $2, match = $3, pattern = $4, set_category_id = $5, account_id = $6, amount_min_cents = $7,
                     amount_max_cents = $8, priority = $9, enabled = $10, also_category_ids = $11 WHERE id = $1",
        None => "INSERT INTO category_rules (field, match, pattern, set_category_id, account_id, amount_min_cents, amount_max_cents, priority, enabled, also_category_ids)
                 SELECT $2, $3, $4, $5, $6, $7, $8, $9, $10, $11 WHERE $1::bigint IS NULL",
    };
    let n = sqlx::query(q)
        .bind(id)
        .bind(&v.field)
        .bind(&v.r#match)
        .bind(&v.pattern)
        .bind(v.set_category_id)
        .bind(v.account_id)
        .bind(v.amount_min)
        .bind(v.amount_max)
        .bind(v.priority)
        .bind(v.enabled)
        .bind(&also)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    let stats = classifier::classify_after_rule(&mut tx, released).await?;
    let changed = stats.changed;
    if form.preview.is_some() {
        // A few of the rows it would move, and where to.
        type Change = (NaiveDate, String, i64, Option<String>, Vec<String>);
        let rows: Vec<Change> = sqlx::query_as(
            "SELECT t.posted_date, coalesce(t.display_name, al.display_name, nullif(t.payee_raw, ''), t.description_raw), t.amount_cents, c.name,
                    ARRAY(SELECT x.name FROM unnest(t.also_category_ids) WITH ORDINALITY AS u(id, n) JOIN categories x ON x.id = u.id ORDER BY u.n)
             FROM transactions t LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized
             LEFT JOIN categories c ON c.id = t.category_id
             WHERE t.id = ANY($1) ORDER BY t.posted_date DESC, t.id LIMIT 8",
        )
        .bind(&stats.changed_ids)
        .fetch_all(&mut *tx)
        .await?;
        tx.rollback().await?;
        let changes: Vec<_> = rows.iter().map(|r| serde_json::json!({ "date": r.0, "title": r.1, "amount_cents": r.2, "category": r.3, "also": r.4 })).collect();
        return Ok(axum::Json(serde_json::json!({ "ok": true, "message": changed.to_string(), "changes": changes })).into_response());
    }
    tx.commit().await?;
    rules_reply(ctx, format!("Rule saved. {} recategorized", pluralize(changed as i64, "transaction")))
}

fn rules_reply(ctx: &Ctx, message: String) -> Res {
    Ok(ctx.redirect_notice("/settings/rules", &message))
}

pub async fn create_rule(State(st): State<AppState>, ctx: Ctx, Form(f): Form<RuleForm>) -> Res {
    save_rule(&st, &ctx, None, f).await
}

pub async fn update_rule(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<RuleForm>) -> Res {
    save_rule(&st, &ctx, Some(id), f).await
}

/// With preview=1, only says what would happen to its transactions.
pub async fn delete_rule(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(p): Form<Vec<(String, String)>>) -> Res {
    let mut tx = st.db.begin().await?;
    let Some(was) = edits::rule_row(&mut tx, id).await? else { return Err(AppError::NotFound) };
    edits::remember(&mut tx).await?;
    let released = classifier::rule(&mut tx, id).await?;
    sqlx::query("DELETE FROM category_rules WHERE id = $1").bind(id).execute(&mut *tx).await?;
    let changed = classifier::classify_after_rule(&mut tx, released).await?.changed_ids;
    let said = edits::where_to(&mut tx, &changed).await?;
    if first_value(&p, "preview").is_some() {
        tx.rollback().await?;
        return rules_reply(&ctx, said);
    }
    let undo = edits::keep_rule_change(&mut tx, was, true).await?;
    tx.commit().await?;
    undoable_reply(&ctx, &format!("Rule deleted. {said}"), undo)
}

pub async fn rerun_rules(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut tx = st.db.begin().await?;
    let changed = classifier::classify_range(&mut tx, None, None).await?.changed;
    tx.commit().await?;
    rules_reply(&ctx, format!("Rules re-applied. {} changed", pluralize(changed as i64, "transaction")))
}
