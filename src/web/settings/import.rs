//! Settings → Import CSV: upload, column mapping and import.

use askama::Template;
use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::Form;
use chrono::{DateTime, NaiveDate, Utc};
use uuid::Uuid;

use crate::web::core::*;
use crate::imports::importer::{self, ImportResult, Inspection, Request as ImportRequest};
use crate::imports::mappings::RawMapping;
use crate::models::Account;
use crate::state::AppState;
use crate::util::{parse_iso_date, pluralize};
use crate::{money, ui};

pub struct ManualRow {
    pub id: Uuid,
    pub name: String,
    pub sub: String,
}

pub struct PastImport {
    pub id: i64,
    pub label: String,
    pub sub: String,
    pub confirm: String,
}

#[derive(Template)]
#[template(path = "import.html")]
struct ImportPage {
    l: Layout,
    accounts: Vec<ManualRow>,
    imports: Vec<PastImport>,
    /// The account you came from, picked in the list.
    selected: Option<Uuid>,
    types: Vec<(&'static str, &'static str)>,
}

#[derive(serde::Deserialize)]
pub struct ImportQuery {
    account: Option<String>,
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
            let mut sub = format!("{} · {}", a.institution, a.type_label());
            // Only say so when there has been an import; an account made by hand may never get one.
            if last.is_some() {
                sub.push_str(&format!(" · Last import {}", ui::within(ui::time_label(last, ctx.tz))));
            }
            ManualRow { id: a.id, name: a.name(), sub }
        })
        .collect())
}

pub async fn import_page(State(st): State<AppState>, ctx: Ctx, axum::extract::Query(q): axum::extract::Query<ImportQuery>) -> Res {
    let accounts = manual_rows(&st, &ctx).await?;
    type Past = (i64, Uuid, DateTime<Utc>, i32, String, Option<String>, Option<NaiveDate>, Option<NaiveDate>);
    let past: Vec<Past> = sqlx::query_as(
        "SELECT id, account_id, imported_at, cardinality(transaction_ids), kind, file_name, first_date, last_date FROM csv_imports ORDER BY id DESC LIMIT 10",
    )
    .fetch_all(&st.db)
    .await?;
    let day = |d: NaiveDate| d.format("%b %-d, %Y").to_string();
    let imports = past
        .into_iter()
        .filter_map(|(id, account, at, rows, kind, file, first, last)| {
            let name = &accounts.iter().find(|a| a.id == account)?.name;
            let dates = match (first, last) {
                (Some(a), Some(b)) if a != b => Some(format!("{} to {}", day(a), day(b))),
                (Some(a), _) => Some(day(a)),
                _ => None,
            };
            let (what, confirm) = if kind == "holdings" {
                ("holdings".to_string(), "Undo this import? Holdings and balance go back to what they were".to_string())
            } else {
                (
                    format!("{} added", pluralize(rows as i64, "transaction")),
                    format!("Undo this import? The {rows} it added are deleted, with any changes you made to them, and the balance goes back"),
                )
            };
            let sub = [file, dates, Some(what)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            Some(PastImport { id, label: format!("{name} · {}", ui::time_label(Some(at), ctx.tz)), sub, confirm })
        })
        .collect();
    let selected = q.account.and_then(|a| Uuid::parse_str(&a).ok());
    let types = crate::models::ACCOUNT_TYPES.iter().map(|t| (*t, crate::models::type_label(t))).collect();
    render(ImportPage { l: ctx.layout("Import Data"), accounts, imports, selected, types })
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
    file_name: String,
    result: Option<ImportResult>,
    error: Option<String>,
    /// An account with nothing in it yet (just made for this file), which Cancel removes.
    fresh: bool,
}

impl MappingPage {
    /// The warnings on screen, sent back with Import so it only stops for ones you haven't seen.
    pub fn seen(&self) -> String {
        self.result.as_ref().map(|r| r.warnings.join("\n")).unwrap_or_default()
    }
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
    let (mut new_name, mut new_institution, mut new_type) = (String::new(), String::new(), String::new());
    let mut bytes: Option<Vec<u8>> = None;
    let mut file_name = String::new();
    while let Ok(Some(field)) = mp.next_field().await {
        match field.name().unwrap_or("") {
            "account_id" => account_id = field.text().await.unwrap_or_default(),
            "new_name" => new_name = field.text().await.unwrap_or_default(),
            "new_institution" => new_institution = field.text().await.unwrap_or_default(),
            "new_type" => new_type = field.text().await.unwrap_or_default(),
            "file" => {
                file_name = field.file_name().unwrap_or_default().chars().take(100).collect();
                match field.bytes().await {
                    Ok(b) => bytes = Some(b.to_vec()),
                    Err(_) => return Ok(ctx.redirect_alert("/settings/import", "The file is larger than 2 MB")),
                }
            }
            _ => {}
        }
    }
    let Some(bytes) = bytes.filter(|b| !b.is_empty() || !file_name.is_empty()) else { return Ok(ctx.redirect_alert("/settings/import", "Choose a CSV file")) };
    if bytes.is_empty() {
        return Ok(ctx.redirect_alert("/settings/import", "That file is empty"));
    }
    if bytes.len() > importer::MAX_CSV_BYTES {
        return Ok(ctx.redirect_alert("/settings/import", "The file is larger than 2 MB"));
    }
    let csv = importer::decode(&bytes);
    // The file is checked first, so a bad one doesn't leave a new account behind.
    let kind = match importer::detect_kind(&csv) {
        Ok(k) => k.to_string(),
        Err(e) => return Ok(ctx.redirect_alert("/settings/import", &e.to_string())),
    };
    let account_id = if account_id.trim() == "new" {
        let name: String = new_name.trim().chars().take(80).collect();
        let institution: String = new_institution.trim().chars().take(80).collect();
        if name.is_empty() {
            return Ok(ctx.redirect_alert("/settings/import", "Name the new account"));
        }
        if institution.is_empty() {
            return Ok(ctx.redirect_alert("/settings/import", "Say which institution the new account is at"));
        }
        if !crate::models::ACCOUNT_TYPES.contains(&new_type.as_str()) {
            return Ok(ctx.redirect_alert("/settings/import", "Choose what kind of account it is"));
        }
        let mut conn = st.db.acquire().await?;
        // One left at "Check columns" was never really made, so it doesn't hold its name for another type.
        let unused: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM accounts WHERE pending_import AND lower(institution) = lower($1) AND lower(coalesce(display_name, source_name)) = lower($2) AND account_type <> $3",
        )
        .bind(&institution)
        .bind(&name)
        .bind(&new_type)
        .fetch_all(&mut *conn)
        .await?;
        for id in unused {
            discard_unused(&st.db, id).await?;
        }
        // The same account named twice in a row is reused, not doubled.
        let same: Option<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE is_manual AND lower(institution) = lower($1) AND lower(coalesce(display_name, source_name)) = lower($2) LIMIT 1")
            .bind(&institution)
            .bind(&name)
            .fetch_optional(&mut *conn)
            .await?;
        // The same name and institution as one you have, but a different kind: say so rather than guess.
        if let Some(id) = same {
            let have: String = sqlx::query_scalar("SELECT account_type FROM accounts WHERE id = $1").bind(id).fetch_one(&mut *conn).await?;
            if have != new_type {
                return Ok(ctx.redirect_alert(
                    "/settings/import",
                    &format!("You already have a {} account called {name} at {institution}. Pick it from the list, or give the new one a different name", crate::models::type_label(&have).to_lowercase()),
                ));
            }
        }
        match same {
            Some(id) => id,
            None => {
                // Out of sight until something is imported into it, so leaving at "Check columns" leaves nothing behind.
                sqlx::query("DELETE FROM accounts WHERE pending_import AND created_at < now() - interval '1 day'").execute(&mut *conn).await?;
                let id = crate::web::accounts::insert_manual(&mut conn, &name, &institution, &new_type).await?;
                sqlx::query("UPDATE accounts SET pending_import = true WHERE id = $1").bind(id).execute(&mut *conn).await?;
                id
            }
        }
    } else {
        let Ok(id) = Uuid::parse_str(account_id.trim()) else { return Ok(ctx.redirect_alert("/settings/import", "Pick an account")) };
        id
    };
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
        as_of_date: info.dated.filter(|d| *d <= ctx.today).unwrap_or(ctx.today).to_string(),
        info,
        balance: String::new(),
        balance_from_holdings: true,
        file_name,
        result: None,
        error: None,
        fresh: is_fresh(&st.db, account_id).await,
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
    let action = get("commit_action");
    // "It's really holdings / transactions": read the same file the other way, with fresh guesses.
    if let Some(other) = action.strip_prefix("as_").filter(|k| importer::KINDS.contains(k)) {
        let Ok(info) = importer::inspect_file(&st.db, account_id, other, &csv).await else { return Ok(ctx.redirect_alert("/settings/import", "That file can't be read that way")) };
        let mut conn = st.db.acquire().await?;
        let account = Account::find(&mut conn, account_id).await?.or_404()?;
        return render(MappingPage {
            l: ctx.layout("Check columns"),
            account_id,
            account_name: account.name(),
            m: info.guess.clone(),
            kind: other.to_string(),
            csv,
            as_of_date: info.dated.filter(|d| *d <= ctx.today).unwrap_or(ctx.today).to_string(),
            info,
            balance: String::new(),
            balance_from_holdings: true,
            file_name: get("file_name").chars().take(100).collect(),
            result: None,
            error: None,
            fresh: is_fresh(&st.db, account_id).await,
        });
    }
    // Only the Import button saves anything; any other action just previews.
    let dry_run = action != "import";
    let file_name: String = get("file_name").chars().take(100).collect();
    let mut conn = st.db.acquire().await?;
    let Some(account) = Account::find(&mut conn, account_id).await? else { return Ok(ctx.redirect_alert("/settings/import", "Pick an account")) };
    drop(conn);
    let fresh_now = is_fresh(&st.db, account_id).await;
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
        file_name: file_name.clone(),
        result,
        error,
        fresh: fresh_now,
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
        file_name: Some(file_name.clone()).filter(|f| !f.is_empty()),
    };
    // Import pressed without Preview: something that looks wrong (signs flipped, say) is shown first.
    if !dry_run
        && let Ok(check) = importer::run(&st.db, &st.cfg, ImportRequest { dry_run: true, save_mapping: false, ..req.clone() }).await
        && check.warnings.iter().any(|w| !importer::only_a_note(w))
        && check.warnings.join("\n") != get("seen_warnings").replace("\r\n", "\n")
    {
        let info = importer::inspect_file(&st.db, account_id, &kind, &csv).await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        return render(page(Some(check), Some("Nothing was imported yet. Check the note under Preview, then press Import again if it's right".into()), info));
    }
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

/// POST /settings/import/restore: replaces everything with a backup file.
pub async fn restore_backup(State(st): State<AppState>, ctx: Ctx, mut mp: Multipart) -> Res {
    let (mut sure, mut bytes) = (false, vec![]);
    while let Ok(Some(field)) = mp.next_field().await {
        match field.name().unwrap_or("") {
            "sure" => sure = field.text().await.is_ok_and(|v| v == "1"),
            "file" => match field.bytes().await {
                Ok(b) => bytes = b.to_vec(),
                Err(_) => return Ok(ctx.redirect_alert("/settings/import", "That file is too large")),
            },
            _ => {}
        }
    }
    if bytes.is_empty() {
        return Ok(ctx.redirect_alert("/settings/import", "Choose a backup file"));
    }
    if !sure {
        return Ok(ctx.redirect_alert("/settings/import", "Nothing was changed. Tick the box to say the backup replaces what's here"));
    }
    let mut conn = st.db.acquire().await?;
    Ok(match crate::backup::restore(&mut conn, &bytes).await {
        Ok(r) => ctx.redirect_notice(
            "/settings/import",
            &format!("Restored {} and {} from {}", pluralize(r.accounts, "account"), pluralize(r.transactions, "transaction"), ui::within(ui::time_label(Some(r.made_at), ctx.tz))),
        ),
        Err(crate::backup::BackupError::Refused(why)) => ctx.redirect_alert("/settings/import", &format!("{why}. Nothing was changed")),
        Err(e) => {
            tracing::error!("Restoring a backup failed: {e}");
            ctx.redirect_alert("/settings/import", "That backup couldn't be read. Nothing was changed")
        }
    })
}

pub async fn undo_import(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    match importer::undo(&st.db, &st.cfg, id).await {
        Ok(n) => Ok(ctx.redirect_notice("/settings/import", &if n == 0 { "Import undone".to_string() } else { format!("Import undone. {} removed", pluralize(n as i64, "transaction")) })),
        Err(e) => Ok(ctx.redirect_alert("/settings/import", &e.to_string())),
    }
}

pub fn import_message(r: &ImportResult) -> String {
    if r.kind == "holdings" {
        format!("Imported {}", pluralize(r.holdings as i64, "holding"))
    } else {
        let which: Vec<String> = r.errors.iter().take(3).map(|e| format!("row {}: {}", e.row, e.message)).collect();
        let skipped =
            if r.errors.is_empty() { String::new() } else { format!(". {} skipped ({})", pluralize(r.errors.len() as i64, "row"), which.join("; ")) };
        let newer = r.newer_balance.map(|d| format!(". The balance from {} is newer, so it stays current", d.format("%b %-d, %Y"))).unwrap_or_default();
        let notes: String = r.warnings.iter().filter(|w| importer::only_a_note(w)).map(|w| format!(". {w}")).collect();
        let unknown = if r.resulting_balance.is_none() { ". The file has no balance: enter today's on the account's page so it counts in your totals" } else { "" };
        format!("Imported: {} new, {} updated, {} already there{skipped}{newer}{notes}{unknown}", r.added, r.updated, r.unchanged)
    }
}

/// A manual account with no data of any kind yet.
async fn is_fresh(db: &sqlx::PgPool, id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT a.is_manual AND NOT EXISTS (SELECT 1 FROM transactions WHERE account_id = a.id) AND NOT EXISTS (SELECT 1 FROM balance_snapshots WHERE account_id = a.id)
           AND NOT EXISTS (SELECT 1 FROM holding_snapshots WHERE account_id = a.id) AND NOT EXISTS (SELECT 1 FROM csv_imports WHERE account_id = a.id)
         FROM accounts a WHERE a.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Cancel on "Check columns": drops the account made for this file if nothing was imported into it.
pub async fn discard_import(State(st): State<AppState>, Path(id): Path<Uuid>) -> Res {
    discard_unused(&st.db, id).await?;
    Ok(redirect("/settings/import"))
}

async fn discard_unused(db: &sqlx::PgPool, id: Uuid) -> sqlx::Result<()> {
    if is_fresh(db, id).await {
        sqlx::query("DELETE FROM csv_mappings WHERE account_id = $1").bind(id).execute(db).await?;
        sqlx::query("DELETE FROM accounts WHERE id = $1").bind(id).execute(db).await?;
    }
    Ok(())
}
