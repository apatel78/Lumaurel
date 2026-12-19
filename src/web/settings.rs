//! Settings: connections, security, CSV import and export pages, plus the
//! category and rule form endpoints the React app (web/) posts to.

use askama::Template;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::auth::{clear_codes_cookie, codes_cookie, take_codes};
use super::core::*;
use crate::auth::{owner, passkeys, policy, sessions};
use crate::categorize::{classifier, engine, payees};
use crate::imports::importer::{self, ImportResult, Inspection, Request as ImportRequest};
use crate::imports::mappings::RawMapping;
use crate::models::{self, settings, Account, Category};
use crate::providers::quantities;
use crate::state::AppState;
use crate::sync::policy::{backfill_key, Backfill, Trigger};
use crate::sync::{connections, runner::Runner};
use crate::util::{parse_iso_date, pluralize};
use crate::{money, ui};

// ---- Connections ----------------------------------------------------------------

pub struct ConnView {
    pub id: Uuid,
    pub label: String,
    pub plaid: bool,
    pub sub: String,
    pub messages: Vec<(bool, String)>,
    pub paused: Option<String>,
    pub history: Option<String>,
    pub history_running: bool,
    pub accounts: String,
}

pub struct RunView {
    pub when: String,
    pub trigger: String,
    pub status: String,
    pub detail: String,
    pub added: i32,
}

#[derive(Template)]
#[template(path = "connections.html")]
struct ConnectionsPage {
    l: Layout,
    connections: Vec<ConnView>,
    has_simplefin: bool,
    plaid: bool,
    plaid_env: String,
    runs: Vec<RunView>,
}

pub async fn connections_page(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let rows: Vec<(Uuid, String, String, Option<DateTime<Utc>>, Value, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT id, provider, label, last_success_at, last_messages, backoff_until FROM connections ORDER BY created_at")
            .fetch_all(&mut *conn)
            .await?;
    let accounts = Account::all(&mut conn).await?;
    let mut views = vec![];
    for (id, provider, label, last_success, messages, backoff) in rows {
        let names: Vec<String> = accounts.iter().filter(|a| a.connection_id == Some(id)).map(|a| a.name()).collect();
        let backfill: Option<Backfill> = settings::get(&mut conn, &backfill_key(id)).await?.and_then(|v| serde_json::from_value(v).ok());
        let msgs = messages
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| {
                        let code = m["code"].as_str().unwrap_or("");
                        let inst = m["institution"].as_str().map(|i| format!("{i}: ")).unwrap_or_default();
                        (code.starts_with("error"), format!("{inst}{}", m["message"].as_str().unwrap_or("")))
                    })
                    .collect()
            })
            .unwrap_or_default();
        views.push(ConnView {
            id,
            plaid: provider == "plaid",
            sub: format!("{} · last success {}", pluralize(names.len() as i64, "account"), ui::time_label(last_success, ctx.tz)),
            messages: msgs,
            paused: backoff.filter(|b| *b > Utc::now()).map(|b| ui::time_label(Some(b), ctx.tz)),
            history_running: backfill.as_ref().is_some_and(|b| b.running()),
            history: backfill.map(|b| {
                let mut s = format!(
                    "History: {} · {} · {} transactions seen",
                    if b.running() { "downloading" } else { "done" },
                    pluralize(b.windows_fetched, "90-day window"),
                    crate::util::delimit(b.txns_seen)
                );
                if b.running() {
                    s.push_str(&format!(" · back to {}", ui::short_date(st.cfg.local_date(b.next_end), ctx.today)));
                }
                s
            }),
            accounts: names.join(" · "),
            label,
        });
    }
    let runs: Vec<(DateTime<Utc>, String, String, Option<String>, Value, i32)> =
        sqlx::query_as("SELECT started_at, trigger, status, note, errors_list, txns_added FROM sync_runs ORDER BY started_at DESC LIMIT 10")
            .fetch_all(&mut *conn)
            .await?;
    let runs = runs
        .into_iter()
        .map(|(t, trigger, status, note, errors, added)| {
            let mut parts: Vec<String> = errors.as_array().map(|a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect()).unwrap_or_default();
            if let Some(n) = note.filter(|n| !n.is_empty()) {
                parts.push(n);
            }
            RunView { when: ui::time_label(Some(t), ctx.tz), trigger, status, detail: parts.join(" "), added }
        })
        .collect();
    render(ConnectionsPage {
        l: ctx.layout("Connections"),
        has_simplefin: views.iter().any(|c| !c.plaid),
        connections: views,
        plaid: st.cfg.plaid_configured(),
        plaid_env: st.cfg.plaid_env.clone(),
        runs,
    })
}

#[derive(Deserialize)]
pub struct SetupTokenForm {
    setup_token: Option<String>,
}

fn runner(st: &AppState) -> Runner {
    Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone())
}

/// Claims a SimpleFIN setup token, then downloads history.
pub async fn connect_simplefin(State(st): State<AppState>, ctx: Ctx, Form(f): Form<SetupTokenForm>) -> Res {
    let token = f.setup_token.unwrap_or_default();
    if let Err(e) = connections::connect_simplefin(&st.db, &st.cfg, st.http.as_ref(), token.trim()).await {
        return Ok(ctx.redirect_alert("/settings/connections", &e));
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let mut notice = format!("SimpleFIN connected. {} found. Check each institution below.", pluralize(result.accounts_seen, "account"));
    if let Some(n) = result.note {
        notice = format!("{notice} {n}");
    }
    Ok(ctx.redirect_notice("/settings/coverage", &notice))
}

pub async fn remove_connection(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    match connections::remove(&st.db, &st.cfg, st.http.as_ref(), id).await {
        Ok(()) => Ok(ctx.redirect_notice("/settings/connections", "Connection removed. Its accounts and history are kept.")),
        Err(e) => Ok(ctx.redirect_alert("/settings/connections", &e)),
    }
}

/// Fetches older history now (uses the daily request budget).
pub async fn backfill(State(st): State<AppState>, ctx: Ctx, Path(_id): Path<Uuid>) -> Res {
    let result = runner(&st).run(Trigger::Backfill).await?;
    let mut parts = vec![if result.status == "error" { result.errors.first().cloned().unwrap_or_default() } else { "History download ran.".into() }];
    if let Some(n) = result.note {
        parts.push(n);
    }
    Ok(ctx.redirect_notice("/settings/connections", &parts.join(" ")))
}

#[derive(Deserialize, Default)]
pub struct LinkTokenBody {
    connection_id: Option<String>,
    /// "bank", "investments" (HSA, brokerage) or "loans": decides which institutions Link lists.
    purpose: Option<String>,
}

pub async fn plaid_link_token(State(st): State<AppState>, Json(b): Json<LinkTokenBody>) -> Res {
    let id = b.connection_id.as_deref().and_then(|c| Uuid::parse_str(c).ok());
    let purpose = crate::providers::plaid::normalize_purpose(b.purpose.as_deref());
    match connections::create_link_token(&st.db, &st.cfg, st.http.as_ref(), id, purpose).await {
        Ok(t) => Ok(Json(json!({ "linkToken": t })).into_response()),
        Err(e) => Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e)),
    }
}

#[derive(Deserialize)]
pub struct ExchangeBody {
    public_token: Option<String>,
    institution: Option<String>,
    purpose: Option<String>,
}

pub async fn plaid_exchange(State(st): State<AppState>, ctx: Ctx, Json(b): Json<ExchangeBody>) -> Res {
    let institution: String =
        b.institution.map(|i| i.trim().chars().take(80).collect::<String>()).filter(|i| !i.is_empty()).unwrap_or_else(|| "Plaid institution".into());
    if let Err(e) = connections::connect_plaid(
        &st.db,
        &st.cfg,
        st.http.as_ref(),
        b.public_token.as_deref().unwrap_or(""),
        &institution,
        crate::providers::plaid::normalize_purpose(b.purpose.as_deref()),
    )
    .await
    {
        return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e));
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let msg = format!("{institution} connected. {} found. Check it below.", pluralize(result.accounts_seen, "account"));
    Ok(with_flash(Json(json!({ "ok": true, "redirect": "/settings/coverage" })).into_response(), &msg, ctx.secure))
}

pub async fn reconnected(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    connections::mark_reconnected(&st.db, id).await?;
    Ok(with_flash(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), "Reconnected. The next sync will try again.", ctx.secure))
}

#[derive(Template)]
#[template(path = "plaid_oauth.html")]
struct PlaidOauthPage {
    l: Layout,
}

/// Plaid sends you back here after signing in on a bank's own site.
pub async fn plaid_oauth(ctx: Ctx) -> Res {
    render(PlaidOauthPage { l: ctx.layout("Plaid") })
}

// ---- Categories ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct CategoryForm {
    name: Option<String>,
    kind: Option<String>,
    color: Option<String>,
    /// An emoji or short symbol shown in place of the color dot. Empty clears it.
    icon: Option<String>,
}

/// The icon to save: None for blank, an error for anything that isn't a short symbol.
fn category_icon(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let icon = raw.unwrap_or_default().trim();
    if icon.is_empty() {
        Ok(None)
    } else if icon.chars().count() > 12 || icon.chars().any(char::is_whitespace) {
        Err("An icon is a single emoji or symbol")
    } else {
        Ok(Some(icon.to_string()))
    }
}

fn valid_color(c: &str) -> bool {
    c.len() == 7 && ui::is_color(c)
}

async fn name_taken(conn: &mut sqlx::PgConnection, name: &str, except: Option<i64>) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE lower(name) = lower($1) AND id IS DISTINCT FROM $2)")
        .bind(name)
        .bind(except)
        .fetch_one(conn)
        .await
}

fn category_problem(name: &str, color: &str) -> Option<String> {
    if name.is_empty() {
        Some("Enter a name".into())
    } else if name.chars().count() > 40 {
        Some("Names are at most 40 characters".into())
    } else if !valid_color(color) {
        Some("Pick a color".into())
    } else {
        None
    }
}

pub async fn create_category(State(st): State<AppState>, ctx: Ctx, Form(f): Form<CategoryForm>) -> Res {
    let name = f.name.unwrap_or_default().trim().to_string();
    let color = f.color.unwrap_or_default().to_lowercase();
    let kind = f.kind.unwrap_or_default();
    let to = "/settings/categories";
    if let Some(p) = category_problem(&name, &color) {
        return Ok(ctx.redirect_alert(to, &p));
    }
    // Transfers are built in and detected automatically; categories are for spending and income.
    if !["expense", "income"].contains(&kind.as_str()) {
        return Ok(ctx.redirect_alert(to, "Pick Spending or Income"));
    }
    let icon = match category_icon(f.icon.as_deref()) {
        Ok(i) => i,
        Err(e) => return Ok(ctx.redirect_alert(to, e)),
    };
    let mut conn = st.db.acquire().await?;
    if name_taken(&mut conn, &name, None).await? {
        return Ok(ctx.redirect_alert(to, &format!("“{name}” already exists")));
    }
    sqlx::query(
        "INSERT INTO categories (name, kind, color, icon, sort_order)
         VALUES ($1, $2, $3, $4, (SELECT coalesce(max(sort_order), 0) + 10 FROM categories))",
    )
        .bind(&name)
        .bind(&kind)
        .bind(&color)
        .bind(&icon)
        .execute(&mut *conn)
        .await?;
    Ok(ctx.redirect_notice(to, &format!("Added {name}.")))
}

pub async fn update_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<CategoryForm>) -> Res {
    let name = f.name.unwrap_or_default().trim().to_string();
    let color = f.color.unwrap_or_default().to_lowercase();
    let to = "/settings/categories";
    if let Some(p) = category_problem(&name, &color) {
        return Ok(ctx.redirect_alert(to, &p));
    }
    let icon = match category_icon(f.icon.as_deref()) {
        Ok(i) => i,
        Err(e) => return Ok(ctx.redirect_alert(to, e)),
    };
    let mut conn = st.db.acquire().await?;
    let c = Category::find(&mut conn, id).await?.or_404()?;
    if name_taken(&mut conn, &name, Some(id)).await? {
        return Ok(ctx.redirect_alert(to, &format!("“{name}” already exists")));
    }
    // No icon field at all (an older form) leaves the icon as it was.
    let icon = if f.icon.is_some() { icon } else { c.icon };
    sqlx::query("UPDATE categories SET name = $2, color = $3, icon = $4 WHERE id = $1")
        .bind(id)
        .bind(&name)
        .bind(&color)
        .bind(&icon)
        .execute(&mut *conn)
        .await?;
    Ok(ctx.redirect_notice(to, "Saved."))
}

#[derive(Deserialize)]
pub struct ArchiveForm {
    archived: Option<String>,
}

/// Archiving hides a category from the picker and stops its rules; past transactions keep it.
pub async fn archive_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<ArchiveForm>) -> Res {
    let archived = f.archived.as_deref() == Some("1");
    let to = "/settings/categories";
    let mut tx = st.db.begin().await?;
    let c = Category::find(&mut tx, id).await?.or_404()?;
    if c.key.as_deref() == Some("transfer") {
        return Ok(ctx.redirect_alert(to, "Transfers are built in and detected automatically, so they can't be archived."));
    }
    sqlx::query("UPDATE categories SET archived = $2 WHERE id = $1").bind(id).bind(archived).execute(&mut *tx).await?;
    classifier::classify_range(&mut tx, None, None).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice(to, &format!("{} {}.", if archived { "Archived" } else { "Restored" }, c.name)))
}

/// Deletes an archived category for good. Its transactions become uncategorized (and are
/// re-filed by your rules and the built-in matching); its rules, budgets and limits go with it.
pub async fn delete_category(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let to = "/settings/categories";
    let mut tx = st.db.begin().await?;
    let c = Category::find(&mut tx, id).await?.or_404()?;
    if c.key.as_deref() == Some("transfer") {
        return Ok(ctx.redirect_alert(to, "Transfers are built in and detected automatically, so they can't be deleted."));
    }
    if !c.archived {
        return Ok(ctx.redirect_alert(to, &format!("Archive {} before deleting it.", c.name)));
    }
    let splits: i64 = sqlx::query_scalar("SELECT count(DISTINCT transaction_id) FROM transaction_splits WHERE category_id = $1").bind(id).fetch_one(&mut *tx).await?;
    if splits > 0 {
        return Ok(ctx.redirect_alert(
            to,
            &format!("{} is used in {} split transaction{}. Change those splits first.", c.name, splits, if splits == 1 { "" } else { "s" }),
        ));
    }
    let moved = sqlx::query("UPDATE transactions SET category_id = NULL, category_locked = false WHERE category_id = $1").bind(id).execute(&mut *tx).await?.rows_affected();
    sqlx::query("DELETE FROM categories WHERE id = $1").bind(id).execute(&mut *tx).await?;
    classifier::classify_range(&mut tx, None, None).await?;
    tx.commit().await?;
    let note = if moved == 0 { String::new() } else { format!(" Its {} transaction{} were re-filed.", moved, if moved == 1 { "" } else { "s" }) };
    Ok(ctx.redirect_notice(to, &format!("Deleted {}.{note}", c.name)))
}

// ---- Rules ---------------------------------------------------------------------------

pub const RULE_FIELDS: [(&str, &str); 3] = [("payee", "Payee"), ("description", "Bank description"), ("memo", "Memo")];
pub const RULE_MATCHES: [(&str, &str); 4] = [("contains", "contains"), ("equals", "is exactly"), ("starts_with", "starts with"), ("regex", "matches regex")];

#[derive(Clone, Default, Deserialize)]
pub struct RuleForm {
    field: Option<String>,
    r#match: Option<String>,
    pattern: Option<String>,
    set_category_id: Option<String>,
    account_id: Option<String>,
    amount_min: Option<String>,
    amount_max: Option<String>,
    priority: Option<String>,
    enabled: Option<String>,
}

pub struct RuleFormValues {
    pub field: String,
    pub match_type: String,
    pub pattern: String,
    pub set_category_id: String,
    pub account_id: String,
    pub amount_min: String,
    pub amount_max: String,
    pub priority: String,
    pub enabled: bool,
}

fn values_of(f: &RuleForm) -> RuleFormValues {
    RuleFormValues {
        field: f.field.clone().unwrap_or_default(),
        match_type: f.r#match.clone().unwrap_or_default(),
        pattern: f.pattern.clone().unwrap_or_default(),
        set_category_id: f.set_category_id.clone().unwrap_or_default(),
        account_id: f.account_id.clone().unwrap_or_default(),
        amount_min: f.amount_min.clone().unwrap_or_default(),
        amount_max: f.amount_max.clone().unwrap_or_default(),
        priority: f.priority.clone().unwrap_or_default(),
        enabled: f.enabled.as_deref() != Some("0") && f.enabled.is_some(),
    }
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

fn validate_rule(f: &RuleFormValues) -> Result<ValidRule, String> {
    if !RULE_FIELDS.iter().any(|(v, _)| *v == f.field) {
        return Err("Pick a field".into());
    }
    if !RULE_MATCHES.iter().any(|(v, _)| *v == f.match_type) {
        return Err("Pick a match type".into());
    }
    let mut pattern = f.pattern.trim().to_string();
    if f.match_type != "regex" {
        pattern = pattern.to_uppercase();
    }
    if pattern.is_empty() {
        return Err("Enter text to match".into());
    }
    if pattern.chars().count() > 200 {
        return Err("Too long (200 max)".into());
    }
    if f.match_type == "regex"
        && let Some(e) = engine::validate_regex(&pattern) {
            return Err(e);
        }
    let Ok(set_category_id) = f.set_category_id.parse::<i64>() else { return Err("Pick a category".into()) };
    let dollars = |s: &str| -> Result<Option<i64>, String> {
        if s.trim().is_empty() { Ok(None) } else { money::parse_dollars(s).map(|c| Some(c.abs())).map_err(|_| "Amounts are dollars, like 25 or 9.99".to_string()) }
    };
    let amount_min = dollars(&f.amount_min)?;
    let amount_max = dollars(&f.amount_max)?;
    if let (Some(a), Some(b)) = (amount_min, amount_max)
        && a > b {
            return Err("Max is below min".into());
        }
    let priority = if f.priority.trim().is_empty() { 100 } else { f.priority.trim().parse::<i32>().map_err(|_| "Priority is 0 to 10000".to_string())? };
    if !(0..=10_000).contains(&priority) {
        return Err("Priority is 0 to 10000".into());
    }
    Ok(ValidRule {
        field: f.field.clone(),
        r#match: f.match_type.clone(),
        pattern,
        set_category_id,
        account_id: Uuid::parse_str(f.account_id.trim()).ok(),
        amount_min,
        amount_max,
        priority,
        enabled: f.enabled,
    })
}

async fn save_rule(st: &AppState, ctx: &Ctx, id: Option<i64>, form: RuleForm) -> Res {
    let values = values_of(&form);
    let v = match validate_rule(&values) {
        Ok(v) => v,
        Err(e) if ctx.wants_json => return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e)),
        Err(e) => return Ok(ctx.redirect_alert("/settings/rules", &e)),
    };
    let mut tx = st.db.begin().await?;
    let cat_ok: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1)").bind(v.set_category_id).fetch_one(&mut *tx).await?;
    if !cat_ok {
        drop(tx);
        if ctx.wants_json {
            return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, "Pick a category"));
        }
        return Ok(ctx.redirect_alert("/settings/rules", "Pick a category"));
    }
    let q = match id {
        Some(_) => "UPDATE category_rules SET field = $2, match = $3, pattern = $4, set_category_id = $5, account_id = $6, amount_min_cents = $7,
                     amount_max_cents = $8, priority = $9, enabled = $10 WHERE id = $1",
        None => "INSERT INTO category_rules (field, match, pattern, set_category_id, account_id, amount_min_cents, amount_max_cents, priority, enabled)
                 SELECT $2, $3, $4, $5, $6, $7, $8, $9, $10 WHERE $1::bigint IS NULL",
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
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    let changed = classifier::classify_range(&mut tx, None, None).await?.changed;
    tx.commit().await?;
    rules_reply(ctx, format!("Rule saved. {} recategorized.", pluralize(changed as i64, "transaction")))
}

/// The React app (web/) asks for JSON; the server pages get a redirect.
fn rules_reply(ctx: &Ctx, message: String) -> Res {
    if ctx.wants_json {
        return Ok(axum::Json(serde_json::json!({ "ok": true, "message": message })).into_response());
    }
    Ok(ctx.redirect_notice("/settings/rules", &message))
}

pub async fn create_rule(State(st): State<AppState>, ctx: Ctx, Form(f): Form<RuleForm>) -> Res {
    save_rule(&st, &ctx, None, f).await
}

pub async fn update_rule(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>, Form(f): Form<RuleForm>) -> Res {
    save_rule(&st, &ctx, Some(id), f).await
}

pub async fn delete_rule(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    let mut tx = st.db.begin().await?;
    sqlx::query("DELETE FROM category_rules WHERE id = $1").bind(id).execute(&mut *tx).await?;
    let changed = classifier::classify_range(&mut tx, None, None).await?.changed;
    tx.commit().await?;
    rules_reply(&ctx, format!("Rule deleted. {} recategorized.", pluralize(changed as i64, "transaction")))
}

pub async fn rerun_rules(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut tx = st.db.begin().await?;
    let changed = classifier::classify_range(&mut tx, None, None).await?.changed;
    tx.commit().await?;
    rules_reply(&ctx, format!("Rules re-applied. {} changed.", pluralize(changed as i64, "transaction")))
}

// ---- Security ----------------------------------------------------------------------

pub struct PasskeyView {
    pub id: Uuid,
    pub label: String,
    pub sub: String,
}

pub struct SessionView {
    pub id: String,
    pub description: String,
    pub sub: String,
    pub current: bool,
}

#[derive(Template)]
#[template(path = "security.html")]
struct SecurityPage {
    l: Layout,
    new_codes: Option<Vec<String>>,
    passkeys: Vec<PasskeyView>,
    sessions: Vec<SessionView>,
    codes_left: i64,
}

pub async fn security(State(st): State<AppState>, ctx: Ctx, headers: HeaderMap) -> Res {
    let mut conn = st.db.acquire().await?;
    let pks = passkeys::all(&mut conn).await?;
    let current_id = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    let sess = sessions::all(&mut conn).await?;
    let new_codes = take_codes(&st, &headers);
    let page = SecurityPage {
        l: ctx.layout("Security"),
        passkeys: pks
            .iter()
            .map(|p| PasskeyView {
                id: p.id,
                label: p.device_label.clone(),
                sub: format!(
                    "Added {} · used {}{}",
                    ui::short_date(st.cfg.local_date(p.created_at), ctx.today),
                    ui::time_label(p.last_used_at, ctx.tz),
                    if p.backed_up { " · synced" } else { "" }
                ),
            })
            .collect(),
        sessions: sess
            .iter()
            .map(|s| SessionView {
                id: s.id.clone(),
                description: policy::describe_user_agent(s.user_agent.as_deref()),
                sub: format!(
                    "Signed in {} · active {}{}",
                    ui::short_date(st.cfg.local_date(s.created_at), ctx.today),
                    ui::time_label(Some(s.last_seen_at), ctx.tz),
                    if s.trusted { " · kept signed in" } else { "" }
                ),
                current: s.id == current_id,
            })
            .collect(),
        codes_left: owner::recovery_codes_remaining(&mut conn).await?,
        new_codes: new_codes.clone(),
    };
    let mut r = render(page)?;
    if new_codes.is_some() {
        add_cookie(&mut r, &clear_codes_cookie(ctx.secure));
    }
    Ok(r)
}

#[derive(Deserialize)]
pub struct LabelForm {
    device_label: Option<String>,
}

pub async fn rename_passkey(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<LabelForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    let label = f.device_label.unwrap_or_default();
    passkeys::rename(&mut conn, id, if label.trim().is_empty() { "Passkey" } else { &label }).await?;
    Ok(ctx.redirect_notice("/settings/security", "Renamed."))
}

pub async fn remove_passkey(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    if passkeys::remove(&mut conn, id).await? {
        Ok(ctx.redirect_notice("/settings/security", "Passkey removed."))
    } else {
        Ok(ctx.redirect_alert("/settings/security", "You can't remove your last passkey."))
    }
}

pub async fn revoke_session(State(st): State<AppState>, ctx: Ctx, Path(id): Path<String>) -> Res {
    let current = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    let mut conn = st.db.acquire().await?;
    sqlx::query("DELETE FROM owner_sessions WHERE id = $1 AND id <> $2").bind(&id).bind(&current).execute(&mut *conn).await?;
    Ok(ctx.redirect_notice("/settings/security", "Signed out that device."))
}

pub async fn revoke_other_sessions(State(st): State<AppState>, ctx: Ctx) -> Res {
    let current = ctx.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
    let mut conn = st.db.acquire().await?;
    sqlx::query("DELETE FROM owner_sessions WHERE id <> $1").bind(&current).execute(&mut *conn).await?;
    Ok(ctx.redirect_notice("/settings/security", "Signed out every other device."))
}

#[derive(Template)]
#[template(path = "enroll_link.html")]
struct EnrollLinkPage {
    l: Layout,
    url: String,
    qr: String,
    expires: String,
}

/// A one-time link (and QR code) for registering a passkey on another device.
pub async fn enroll_link(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let (token, expires) = crate::auth::enroll::create(&mut conn, &st.keys.enroll, Utc::now()).await?;
    let url = format!("{}/enroll?token={token}", st.cfg.app_url);
    let mut r = render(EnrollLinkPage {
        l: ctx.layout("Add another device"),
        qr: crate::auth::enroll::qr_svg(&url),
        expires: ui::time_label(Some(expires), ctx.tz),
        url,
    })?;
    // The page holds a live sign-in link: never cache it.
    r.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(r)
}

pub async fn regenerate_codes(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut tx = st.db.begin().await?;
    let codes = owner::replace_recovery_codes(&mut tx, &st.keys.recovery).await?;
    tx.commit().await?;
    let mut r = redirect("/settings/security");
    add_cookie(&mut r, &codes_cookie(&st, &codes, ctx.secure));
    Ok(r)
}

// ---- CSV import -----------------------------------------------------------------------

pub struct ManualRow {
    pub id: Uuid,
    pub label: String,
    pub name: String,
    pub sub: String,
}

#[derive(Template)]
#[template(path = "import.html")]
struct ImportPage {
    l: Layout,
    accounts: Vec<ManualRow>,
}

async fn manual_rows(st: &AppState, ctx: &Ctx) -> Res<Vec<ManualRow>> {
    let mut conn = st.db.acquire().await?;
    let accounts: Vec<Account> = Account::all(&mut conn).await?.into_iter().filter(|a| a.is_manual).collect();
    let maps: Vec<(Uuid, String, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT account_id, kind, last_import_at FROM csv_mappings ORDER BY kind").fetch_all(&mut *conn).await?;
    Ok(accounts
        .iter()
        .map(|a| {
            let mine: Vec<&(Uuid, String, Option<DateTime<Utc>>)> = maps.iter().filter(|m| m.0 == a.id).collect();
            let last = mine.iter().filter_map(|m| m.2).max();
            let kinds: Vec<&str> = mine.iter().map(|m| m.1.as_str()).collect();
            let mut sub = format!("{} · {} · last import {}", a.institution, a.type_label(), ui::time_label(last, ctx.tz));
            if !kinds.is_empty() {
                sub.push_str(&format!(" · saved columns: {}", kinds.join(", ")));
            }
            ManualRow { id: a.id, label: format!("{} ({})", a.name(), a.institution), name: a.name(), sub }
        })
        .collect())
}

pub async fn import_page(State(st): State<AppState>, ctx: Ctx) -> Res {
    let accounts = manual_rows(&st, &ctx).await?;
    render(ImportPage { l: ctx.layout("Import CSV"), accounts })
}

#[derive(Template)]
#[template(path = "import_mapping.html")]
struct MappingPage {
    l: Layout,
    account_id: Uuid,
    account_name: String,
    kind: String,
    csv: String,
    info: Inspection,
    m: RawMapping,
    balance: String,
    as_of_date: String,
    balance_from_holdings: bool,
    result: Option<ImportResult>,
    error: Option<String>,
}

impl MappingPage {
    pub fn sel(&self, key: &str, col: &str) -> bool {
        self.m.get(key).is_some_and(|v| v == col)
    }
    pub fn val(&self, key: &str) -> String {
        self.m.get(key).cloned().unwrap_or_default()
    }
    pub fn negate(&self) -> bool {
        matches!(self.m.get("negate").map(|s| s.as_str()), Some("1" | "true" | "on" | "yes"))
    }
    pub fn cell(&self, row: &[String], i: impl ui::Num<usize>) -> String {
        row.get(i.get()).cloned().unwrap_or_default()
    }
    pub fn short(&self, d: &Option<NaiveDate>) -> String {
        d.map(|d| ui::short_date(d, self.l.today)).unwrap_or_default()
    }
}

/// Step 1: the uploaded file, its columns guessed (or your saved choice).
pub async fn inspect_import(State(st): State<AppState>, ctx: Ctx, mut mp: Multipart) -> Res {
    let mut account_id = String::new();
    let mut kind = String::new();
    let mut bytes: Option<Vec<u8>> = None;
    while let Ok(Some(field)) = mp.next_field().await {
        match field.name().unwrap_or("") {
            "account_id" => account_id = field.text().await.unwrap_or_default(),
            "kind" => kind = field.text().await.unwrap_or_default(),
            "file" => match field.bytes().await {
                Ok(b) => bytes = Some(b.to_vec()),
                Err(_) => return Ok(ctx.redirect_alert("/settings/import", "The file is larger than 2 MB")),
            },
            _ => {}
        }
    }
    let Ok(account_id) = Uuid::parse_str(account_id.trim()) else { return Ok(ctx.redirect_alert("/settings/import", "Pick an account")) };
    let kind = if importer::KINDS.contains(&kind.as_str()) { kind } else { "transactions".into() };
    let Some(bytes) = bytes.filter(|b| !b.is_empty()) else { return Ok(ctx.redirect_alert("/settings/import", "Choose a CSV file")) };
    if bytes.len() > importer::MAX_CSV_BYTES {
        return Ok(ctx.redirect_alert("/settings/import", "The file is larger than 2 MB"));
    }
    let csv = importer::decode(&bytes);
    let info = match importer::inspect_file(&st.db, account_id, &kind, &csv).await {
        Ok(i) => i,
        Err(e) => return Ok(ctx.redirect_alert("/settings/import", &e.to_string())),
    };
    let mut conn = st.db.acquire().await?;
    let account = Account::find(&mut conn, account_id).await?.or_404()?;
    render(MappingPage {
        l: ctx.layout("Check columns"),
        account_id,
        account_name: account.name(),
        m: info.guess.clone(),
        kind,
        csv,
        info,
        balance: String::new(),
        as_of_date: ctx.today.to_string(),
        balance_from_holdings: true,
        result: None,
        error: None,
    })
}

/// Step 2: preview or import with the chosen columns.
pub async fn run_import(State(st): State<AppState>, ctx: Ctx, Form(pairs): Form<Vec<(String, String)>>) -> Res {
    let get = |k: &str| first_value(&pairs, k).unwrap_or_default();
    let Ok(account_id) = Uuid::parse_str(get("account_id").trim()) else { return Ok(ctx.redirect_alert("/settings/import", "Pick an account")) };
    let kind = get("kind");
    let csv = get("csv");
    let mut mapping = RawMapping::new();
    for (k, v) in &pairs {
        if let Some(name) = k.strip_prefix("mapping[").and_then(|r| r.strip_suffix(']')) {
            // A checkbox sends a hidden "0" then "1" when ticked; the last value wins.
            mapping.insert(name.to_string(), v.clone());
        }
    }
    let balance_raw = get("balance");
    let as_of_raw = get("as_of_date");
    let bfh = all_values(&pairs, "balance_from_holdings").iter().any(|v| v == "1");
    let dry_run = get("commit_action") == "preview";
    let mut conn = st.db.acquire().await?;
    let account = Account::find(&mut conn, account_id).await?.or_404()?;
    drop(conn);
    let page = |result: Option<ImportResult>, error: Option<String>, info: Inspection| MappingPage {
        l: ctx.layout("Check columns"),
        account_id,
        account_name: account.name(),
        kind: kind.clone(),
        csv: csv.clone(),
        info,
        m: mapping.clone(),
        balance: balance_raw.clone(),
        as_of_date: if as_of_raw.is_empty() { ctx.today.to_string() } else { as_of_raw.clone() },
        balance_from_holdings: bfh,
        result,
        error,
    };
    let balance = if balance_raw.trim().is_empty() {
        None
    } else {
        match money::parse_dollars(&balance_raw) {
            Ok(c) => Some(c),
            Err(_) => return fail_mapping(&st, &ctx, account_id, &kind, &csv, "Enter the balance as dollars, like 1250.00", &page).await,
        }
    };
    let as_of_date = if as_of_raw.trim().is_empty() {
        None
    } else {
        match parse_iso_date(&as_of_raw) {
            Some(d) => Some(d),
            None => return fail_mapping(&st, &ctx, account_id, &kind, &csv, "Dates are YYYY-MM-DD", &page).await,
        }
    };
    let req = ImportRequest {
        account_id,
        kind: kind.clone(),
        csv: csv.clone(),
        mapping: Some(mapping.clone()),
        as_of_date,
        balance,
        balance_from_holdings: bfh,
        dry_run,
        save_mapping: true,
    };
    match importer::run(&st.db, &st.cfg, req).await {
        Ok(r) if r.dry_run => {
            let info = importer::inspect_file(&st.db, account_id, &kind, &csv).await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
            render(page(Some(r), None, info))
        }
        Ok(r) => Ok(ctx.redirect_notice("/settings/import", &import_message(&r))),
        Err(e) => fail_mapping(&st, &ctx, account_id, &kind, &csv, &e.to_string(), &page).await,
    }
}

async fn fail_mapping(
    st: &AppState,
    ctx: &Ctx,
    account_id: Uuid,
    kind: &str,
    csv: &str,
    message: &str,
    page: &(dyn Fn(Option<ImportResult>, Option<String>, Inspection) -> MappingPage + Sync),
) -> Res {
    match importer::inspect_file(&st.db, account_id, kind, csv).await {
        Ok(info) => render_status(StatusCode::UNPROCESSABLE_ENTITY, page(None, Some(message.to_string()), info)),
        Err(_) => Ok(ctx.redirect_alert("/settings/import", message)),
    }
}

pub fn import_message(r: &ImportResult) -> String {
    if r.kind == "holdings" {
        format!("Imported {}.", pluralize(r.holdings as i64, "holding"))
    } else {
        let skipped = if r.errors.is_empty() { String::new() } else { format!(" {} skipped.", pluralize(r.errors.len() as i64, "row")) };
        format!("Imported: {} new, {} updated, {} already there.{skipped}", r.added, r.updated, r.unchanged)
    }
}

// ---- Export --------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "export.html")]
struct ExportPage {
    l: Layout,
}

pub async fn export_page(ctx: Ctx) -> Res {
    render(ExportPage { l: ctx.layout("Export") })
}

#[derive(Deserialize)]
pub struct RangeQuery {
    from: Option<String>,
    to: Option<String>,
}

fn dec(c: Option<i64>) -> String {
    c.map(money::to_decimal).unwrap_or_default()
}

pub async fn export_download(State(st): State<AppState>, ctx: Ctx, Path(kind): Path<String>, Query(q): Query<RangeQuery>) -> Res {
    let parse = |s: &Option<String>| -> Result<Option<NaiveDate>, ()> {
        match s.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(None),
            Some(v) => parse_iso_date(v).map(Some).ok_or(()),
        }
    };
    let (Ok(from), Ok(to)) = (parse(&q.from), parse(&q.to)) else { return Ok(ctx.redirect_alert("/settings/export", "Dates are YYYY-MM-DD")) };
    let mut conn = st.db.acquire().await?;
    let mut w = csv::Writer::from_writer(vec![]);
    match kind.as_str() {
        // A split transaction is one row per piece.
        "transactions" => {
            type Row = (Uuid, NaiveDate, String, String, String, String, i64, Option<String>, String, Option<String>, bool, bool, String);
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT t.id, t.posted_date, a.institution, coalesce(a.display_name, a.source_name), t.payee_normalized, t.description_raw,
                   coalesce(s.amount_cents, t.amount_cents), c.name, t.kind, coalesce(s.note, t.note), t.pending, s.id IS NOT NULL, t.source
                 FROM transactions t JOIN accounts a ON a.id = t.account_id
                 LEFT JOIN transaction_splits s ON s.transaction_id = t.id
                 LEFT JOIN categories c ON c.id = coalesce(s.category_id, t.category_id)
                 WHERE ($1::date IS NULL OR t.posted_date >= $1) AND ($2::date IS NULL OR t.posted_date <= $2)
                 ORDER BY t.posted_date, t.id, s.position",
            )
            .bind(from)
            .bind(to)
            .fetch_all(&mut *conn)
            .await?;
            w.write_record(["Date", "Account", "Institution", "Payee", "Bank description", "Amount", "Category", "Kind", "Note", "Pending", "Split", "Source", "Id"])?;
            for r in rows {
                w.write_record([
                    r.1.to_string(),
                    text_cell(r.3),
                    text_cell(r.2),
                    text_cell(payees::display(&r.4)),
                    text_cell(r.5),
                    money::to_decimal(r.6),
                    text_cell(r.7.unwrap_or_default()),
                    r.8,
                    text_cell(r.9.unwrap_or_default()),
                    if r.10 { "yes".into() } else { String::new() },
                    if r.11 { "yes".into() } else { String::new() },
                    r.12,
                    r.0.to_string(),
                ])?;
            }
        }
        // As you see them: amount owed shown positive for cards and loans.
        "balances" => {
            let rows: Vec<(NaiveDate, String, String, String, i64, Option<i64>, String)> = sqlx::query_as(
                "SELECT b.as_of_date, coalesce(a.display_name, a.source_name), a.institution, a.account_type, b.balance_cents, b.available_cents, b.source
                 FROM balance_snapshots b JOIN accounts a ON a.id = b.account_id
                 WHERE ($1::date IS NULL OR b.as_of_date >= $1) AND ($2::date IS NULL OR b.as_of_date <= $2)
                 ORDER BY b.as_of_date, a.display_order",
            )
            .bind(from)
            .bind(to)
            .fetch_all(&mut *conn)
            .await?;
            w.write_record(["Date", "Account", "Institution", "Type", "Balance", "Available", "Source"])?;
            for r in rows {
                w.write_record([
                    r.0.to_string(),
                    text_cell(r.1),
                    text_cell(r.2),
                    models::type_label(&r.3).to_string(),
                    money::to_decimal(models::display_balance(&r.3, r.4)),
                    dec(r.5),
                    r.6,
                ])?;
            }
        }
        "holdings" => {
            type Row = (NaiveDate, String, String, Option<String>, String, String, rust_decimal::Decimal, Option<i64>, i64, Option<i64>);
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT h.as_of_date, coalesce(a.display_name, a.source_name), a.institution, s.symbol, s.name, s.security_type, h.quantity,
                   h.price_cents, h.market_value_cents, h.cost_basis_cents
                 FROM holding_snapshots h JOIN accounts a ON a.id = h.account_id JOIN securities s ON s.id = h.security_id
                 WHERE ($1::date IS NULL OR h.as_of_date >= $1) AND ($2::date IS NULL OR h.as_of_date <= $2)
                 ORDER BY h.as_of_date, a.display_order, s.symbol NULLS LAST, s.name",
            )
            .bind(from)
            .bind(to)
            .fetch_all(&mut *conn)
            .await?;
            w.write_record(["Date", "Account", "Institution", "Symbol", "Name", "Type", "Shares", "Price", "Value", "Cost basis"])?;
            for r in rows {
                w.write_record([
                    r.0.to_string(),
                    text_cell(r.1),
                    text_cell(r.2),
                    text_cell(r.3.unwrap_or_default()),
                    text_cell(r.4),
                    models::security_label(&r.5).to_string(),
                    quantities::format(&r.6),
                    dec(r.7),
                    money::to_decimal(r.8),
                    dec(r.9),
                ])?;
            }
        }
        _ => return Err(AppError::NotFound),
    }
    let body = w.into_inner().map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let filename = format!("lumaurel-{kind}-{}.csv", ctx.today);
    Ok((
        [(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\""))],
        body,
    )
        .into_response())
}

/// Text from banks (merchant names, notes) could start with = + - @ and run as a
/// formula when the export is opened in Excel or Sheets; a leading ' keeps it text.
fn text_cell(s: String) -> String {
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s }
}

#[cfg(test)]
mod export_tests {
    #[test]
    fn neutralizes_spreadsheet_formulas() {
        assert_eq!(super::text_cell("=HYPERLINK(\"x\")".into()), "'=HYPERLINK(\"x\")");
        assert_eq!(super::text_cell("@SUM(A1)".into()), "'@SUM(A1)");
        assert_eq!(super::text_cell("Trader Joe's".into()), "Trader Joe's");
    }
}
