//! Imports a CSV export into a manual account. Duplicate-safe: the same or an
//! overlapping file can be imported again.

use std::sync::LazyLock;

use chrono::{NaiveDate, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::csv_file::{self, Table};
use super::mappings::{self, RawMapping};
use super::rows;
use crate::categorize::classifier;
use crate::config::Config;
use crate::income;
use crate::models::display_balance;
use crate::providers::{quantities, Txn};
use crate::sync::{holdings_ingest, txn_ingest};

/// Largest file accepted (a decade of daily rows is well under this).
/// Lambda accepts requests up to 6 MB after encoding, which leaves room for 2 MB of CSV.
pub const MAX_CSV_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_COLUMNS: usize = 100;
pub const MAX_ROWS: usize = 50_000;
pub const KINDS: [&str; 2] = ["transactions", "holdings"];

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Db(#[from] sqlx::Error),
}

fn failed<T>(m: impl Into<String>) -> Result<T, ImportError> {
    Err(ImportError::Failed(m.into()))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub date: Option<NaiveDate>,
    pub description: String,
    pub amount_cents: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct RowErrorOut {
    pub row: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BalanceOut {
    pub date: NaiveDate,
    pub cents: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct RangeOut {
    pub first: NaiveDate,
    pub last: NaiveDate,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub kind: String,
    pub rows: usize,
    pub added: i64,
    pub updated: i64,
    pub unchanged: i64,
    pub holdings: usize,
    pub errors: Vec<RowErrorOut>,
    pub balance: Option<BalanceOut>,
    /// A later balance is already recorded, so the file's balance isn't the current one.
    pub newer_balance: Option<NaiveDate>,
    pub range: Option<RangeOut>,
    /// The account's latest balance once this is in.
    pub resulting_balance: Option<BalanceOut>,
    /// Things that look like mistakes, worth a look before importing.
    pub warnings: Vec<String>,
    pub dry_run: bool,
    pub preview: Vec<Preview>,
}

#[derive(Clone)]
pub struct Request {
    pub account_id: Uuid,
    pub kind: String,
    pub csv: String,
    pub mapping: Option<RawMapping>,
    pub as_of_date: Option<NaiveDate>,
    /// Dollars as the institution shows them (amount owed for loans), in cents.
    pub balance: Option<i64>,
    pub balance_from_holdings: bool,
    pub dry_run: bool,
    pub save_mapping: bool,
    pub file_name: Option<String>,
}

pub struct ManualAccount {
    pub id: Uuid,
    pub account_type: String,
}

pub async fn manual_account(db: &mut PgConnection, id: Uuid) -> Result<ManualAccount, ImportError> {
    let row: Option<String> = sqlx::query_scalar("SELECT account_type FROM accounts WHERE id = $1 AND is_manual").bind(id).fetch_optional(db).await?;
    match row {
        Some(account_type) => Ok(ManualAccount { id, account_type }),
        None => failed("CSV files can only be imported into accounts you added by hand (Accounts, Add a manual account)"),
    }
}

pub async fn saved_mapping(db: &mut PgConnection, account_id: Uuid, kind: &str) -> sqlx::Result<Option<RawMapping>> {
    let v: Option<Value> =
        sqlx::query_scalar("SELECT mapping FROM csv_mappings WHERE account_id = $1 AND kind = $2").bind(account_id).bind(kind).fetch_optional(db).await?;
    Ok(v.map(|v| mappings::raw_from_json(&v)))
}

pub fn table(csv: &str) -> Result<Table, ImportError> {
    if csv.len() > MAX_CSV_BYTES {
        return failed("The file is larger than 2 MB");
    }
    // Spreadsheets and images renamed to .csv are full of control bytes.
    if csv.chars().take(4000).any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return failed("That isn't a CSV file");
    }
    let rows = csv_file::parse_lines(csv);
    if rows.len() < 2 {
        return failed("The file has no data rows");
    }
    // Bank exports have a dozen or so columns; huge headers or row counts are malformed or hostile.
    if rows[0].1.len() > MAX_COLUMNS {
        return failed(format!("The file has more than {MAX_COLUMNS} columns"));
    }
    if rows.len() > MAX_ROWS + 1 {
        return failed(format!("The file has more than {MAX_ROWS} rows; split it into smaller files"));
    }
    Ok(csv_file::split_numbered(rows))
}

/// Text of an uploaded file: UTF-8, or Windows-1252 as banks often send.
pub fn decode(bytes: &[u8]) -> String {
    // Excel's "Unicode text" and some bank tools save UTF-16, which starts with a byte-order mark.
    let utf16 = |rest: &[u8], le: bool| -> String {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|p| if le { u16::from_le_bytes(*p) } else { u16::from_be_bytes(*p) }).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| cp1252(b)).collect(),
    }
}

fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜',
        '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xa0).contains(&b) { HIGH[(b - 0x80) as usize] } else { b as char }
}

/// Rows counted as the file's own lines, titles and blank lines included.
fn in_file(t: &Table, errors: Vec<rows::RowError>) -> Vec<rows::RowError> {
    errors.into_iter().map(|e| rows::RowError { row: t.lines.get(e.row - 2).copied().unwrap_or(e.row), message: e.message }).collect()
}

fn what(given: bool, saved: bool) -> &'static str {
    if given {
        "The column choices"
    } else if saved {
        "The saved column choices"
    } else {
        "The columns could not be matched automatically, so the mapping"
    }
}

fn first_errors(lead: &str, errors: &[rows::RowError]) -> String {
    let shown: Vec<String> = errors.iter().take(3).map(|e| format!("row {}: {}", e.row, e.message)).collect();
    if shown.is_empty() { lead.to_string() } else { format!("{lead} ({})", shown.join("; ")) }
}

async fn write_balance(db: &mut PgConnection, account: &ManualAccount, date: NaiveDate, display_cents: i64) -> sqlx::Result<()> {
    // A loan balance is what you owe; accept "-18450.22" as well as "18450.22".
    let display_cents = if account.account_type == "loan" { display_cents.abs() } else { display_cents };
    sqlx::query(
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source, recorded_at) VALUES ($1, $2, $3, 'csv', now())
         ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents, source = excluded.source, recorded_at = excluded.recorded_at",
    )
    .bind(account.id)
    .bind(date)
    .bind(display_balance(&account.account_type, display_cents))
    .execute(db)
    .await?;
    Ok(())
}

async fn ids_of(db: &mut PgConnection, account_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM transactions WHERE account_id = $1").bind(account_id).fetch_all(db).await
}

static CARD_PAYMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)payment\W*thank you|(credit card|card|crd)\b.*(payment|autopay|epay)|autopay payment|\b(epayment|e-payment)\b").unwrap()
});

/// Leaving card payments aside, are most rows money coming in?
fn mostly_money_in(txns: &[Txn]) -> bool {
    let rest: Vec<i64> = txns.iter().filter(|x| !CARD_PAYMENT.is_match(&x.description)).map(|x| x.amount_cents).collect();
    !rest.is_empty() && rest.iter().filter(|c| **c > 0).count() * 2 > rest.len()
}

const FILE_PAYMENTS: &str = "Check they're filed under Transfers so the money isn't counted twice";

/// Worth knowing after the import too, but no reason to stop it (unlike signs or dates read the wrong way).
pub fn only_a_note(warning: &str) -> bool {
    warning.ends_with(FILE_PAYMENTS) || warning.ends_with(NEWEST_ONLY) || warning.ends_with(BY_HAND_TOO) || warning.ends_with(NO_CONVERSION)
}

const NEWEST_ONLY: &str = "Only the newest are used";
const BY_HAND_TOO: &str = "Delete the ones you typed so they don't count twice";
const NO_CONVERSION: &str = "They're shown as dollars, without converting";

/// Things about the whole file, whatever it lists.
fn file_warnings(t: &Table) -> Vec<String> {
    let mut out = vec![];
    let n = rows::accounts_in(&t.header, &t.data);
    if n > 1 {
        out.push(format!("This file covers {n} accounts, and all of it would go into this one. Split it by account first"));
    }
    let foreign = |c: &str| c.contains(['€', '£']) || c.split(|x: char| !x.is_ascii_alphanumeric()).any(|w| matches!(w, "EUR" | "GBP" | "CHF" | "CAD"));
    if t.header.iter().any(|h| foreign(h)) || t.data.iter().take(50).flatten().any(|c| c.contains(['€', '£']) || (c.trim().len() == 3 && foreign(c))) {
        out.push(format!("These amounts look like another currency. {NO_CONVERSION}"));
    }
    out
}

fn warnings(account_type: &str, t: &Table, m: &mappings::TxnMapping, txns: &[Txn], first_time: bool) -> Vec<String> {
    let mut out = vec![];
    let card = account_type == "credit_card";
    if card && txns.len() > 1 && mostly_money_in(txns) {
        let tick = if m.negate { "untick" } else { "tick" };
        out.push(format!("Most amounts are money in. If these are purchases, {tick} \"Money spent shows as positive\""));
    }
    let column = m.date.as_ref().and_then(|col| t.header.iter().position(|h| h == col));
    if let (true, Some(at), "MDY" | "DMY") = (first_time, column, m.date_order.as_str()) {
        let cells: Vec<&String> =
            t.data.iter().filter_map(|r| r.get(at)).filter(|c| ["MDY", "DMY"].iter().any(|o| csv_file::parse_date(c, o).is_some())).collect();
        let both: Vec<_> = cells.iter().filter_map(|c| Some((csv_file::parse_date(c, "MDY")?, csv_file::parse_date(c, "DMY")?))).collect();
        // A real file covers one stretch of time; the wrong reading scatters it across the year.
        let span = |dates: Vec<NaiveDate>| dates.iter().max().zip(dates.iter().min()).map_or(0, |(a, b)| (*a - *b).num_days());
        let (mdy, dmy): (Vec<_>, Vec<_>) = both.iter().copied().unzip();
        let (chosen, other) = if m.date_order == "MDY" { (span(mdy), span(dmy)) } else { (span(dmy), span(mdy)) };
        if !cells.is_empty() && both.len() == cells.len() && both.iter().any(|(a, b)| a != b) && other * 2 <= chosen * 3 {
            out.push("These dates could be month/day or day/month. Check the preview shows the right months".into());
        }
    }
    // A day ahead can be a time zone; a month or a year ahead is a mistake in the file.
    let ahead = Utc::now().date_naive() + chrono::Duration::days(2);
    let future = txns.iter().filter(|x| x.posted_date.is_some_and(|d| d > ahead)).count();
    if future > 0 {
        out.push(format!("{future} {} dated in the future. Check the dates in the file", if future == 1 { "row is" } else { "rows are" }));
    }
    let payments = txns.iter().filter(|x| (card == (x.amount_cents > 0)) && CARD_PAYMENT.is_match(&x.description)).count();
    if payments > 0 {
        let what = if payments == 1 { "row looks like a card payment" } else { "rows look like card payments" };
        out.push(format!("{payments} {what}. {FILE_PAYMENTS}"));
    }
    out
}

/// Rows already in the account with the same date and text but the opposite sign: a sign that
/// "flip signs" is set the wrong way round, which would add every row a second time.
async fn opposite_sign_warning(db: &mut PgConnection, account_id: Uuid, txns: &[Txn]) -> sqlx::Result<Option<String>> {
    let (Some(first), Some(last)) = (txns.iter().filter_map(|t| t.posted_date).min(), txns.iter().filter_map(|t| t.posted_date).max()) else { return Ok(None) };
    let have: Vec<(NaiveDate, String, i64)> =
        sqlx::query_as("SELECT posted_date, description_raw, amount_cents FROM transactions WHERE account_id = $1 AND posted_date BETWEEN $2 AND $3")
            .bind(account_id)
            .bind(first)
            .bind(last)
            .fetch_all(db)
            .await?;
    let have: std::collections::HashSet<(NaiveDate, &str, i64)> = have.iter().map(|(d, s, c)| (*d, s.as_str(), *c)).collect();
    let flipped = txns
        .iter()
        .filter(|t| t.posted_date.is_some_and(|d| have.contains(&(d, t.description.as_str(), -t.amount_cents)) && !have.contains(&(d, t.description.as_str(), t.amount_cents))))
        .count();
    Ok((flipped > 0 && flipped * 2 >= txns.len())
        .then(|| format!("{flipped} of these rows are already in this account with the opposite sign. If you've imported this file before, the \"flip signs\" box is set the other way this time, and importing would add them again")))
}

async fn latest_balance(db: &mut PgConnection, account: &ManualAccount) -> sqlx::Result<Option<BalanceOut>> {
    let row: Option<(NaiveDate, i64)> =
        sqlx::query_as("SELECT as_of_date, balance_cents FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date DESC LIMIT 1")
            .bind(account.id)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|(date, c)| BalanceOut { date, cents: display_balance(&account.account_type, c) }))
}

async fn balance_on(db: &mut PgConnection, account_id: Uuid, date: NaiveDate) -> sqlx::Result<Option<(i64, String)>> {
    sqlx::query_as("SELECT balance_cents, source FROM balance_snapshots WHERE account_id = $1 AND as_of_date = $2")
        .bind(account_id)
        .bind(date)
        .fetch_optional(db)
        .await
}

/// Takes back what one import added. Returns how many transactions that was.
pub async fn undo(db: &PgPool, cfg: &Config, import_id: i64) -> Result<u64, ImportError> {
    let mut tx = db.begin().await?;
    let held: Option<(Uuid, Option<NaiveDate>, Option<Value>)> =
        sqlx::query_as("SELECT account_id, holdings_date, holdings_before FROM csv_imports WHERE id = $1 FOR UPDATE").bind(import_id).fetch_optional(&mut *tx).await?;
    if let Some((account, Some(date), before)) = held {
        // A later file for the same day owns that day now; it would go back to what this one found.
        let later: Option<i64> = sqlx::query_scalar("SELECT min(id) FROM csv_imports WHERE account_id = $1 AND holdings_date = $2 AND id > $3")
            .bind(account)
            .bind(date)
            .bind(import_id)
            .fetch_one(&mut *tx)
            .await?;
        if let Some(later) = later {
            sqlx::query("UPDATE csv_imports SET holdings_before = $2 WHERE id = $1").bind(later).bind(before).execute(&mut *tx).await?;
        } else {
            sqlx::query("DELETE FROM holding_snapshots WHERE account_id = $1 AND as_of_date = $2").bind(account).bind(date).execute(&mut *tx).await?;
            if let Some(rows) = before {
                sqlx::query("INSERT INTO holding_snapshots SELECT * FROM jsonb_populate_recordset(NULL::holding_snapshots, $1)")
                    .bind(rows)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    type Row = (Uuid, Vec<Uuid>, Option<NaiveDate>, Option<i64>, Option<String>);
    let row: Option<Row> = sqlx::query_as(
        "DELETE FROM csv_imports WHERE id = $1 RETURNING account_id, transaction_ids, balance_date, previous_balance_cents, previous_balance_source",
    )
    .bind(import_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((account, ids, date, cents, source)) = row else { return failed("That import was already undone") };
    // A row another import's file also held stays, and that import now answers for it.
    let others: Vec<(i64, Vec<Uuid>)> = sqlx::query_as("SELECT id, contained_ids FROM csv_imports WHERE account_id = $1 ORDER BY id")
        .bind(account)
        .fetch_all(&mut *tx)
        .await?;
    let mut remaining: std::collections::HashSet<Uuid> = ids.into_iter().collect();
    for (other, contained) in others {
        let kept: Vec<Uuid> = contained.into_iter().filter(|id| remaining.remove(id)).collect();
        if !kept.is_empty() {
            sqlx::query("UPDATE csv_imports SET transaction_ids = transaction_ids || $2 WHERE id = $1").bind(other).bind(&kept).execute(&mut *tx).await?;
        }
    }
    let ids: Vec<Uuid> = remaining.into_iter().collect();
    // Regular payers only suggested because of these deposits go too; the refresh below finds again any that still are.
    sqlx::query("DELETE FROM income_sources WHERE status = 'suggested' AND payee_normalized IN (SELECT payee_normalized FROM transactions WHERE id = ANY($1))")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    let removed = sqlx::query("DELETE FROM transactions WHERE id = ANY($1)").bind(&ids).execute(&mut *tx).await?.rows_affected();
    // If a later import wrote that day's balance, it stays; only what that one would go back to changes.
    let later: Option<i64> = sqlx::query_scalar("SELECT min(id) FROM csv_imports WHERE account_id = $1 AND balance_date = $2 AND id > $3")
        .bind(account)
        .bind(date)
        .bind(import_id)
        .fetch_one(&mut *tx)
        .await?;
    if let Some(later) = later {
        sqlx::query("UPDATE csv_imports SET previous_balance_cents = $2, previous_balance_source = $3 WHERE id = $1")
            .bind(later)
            .bind(cents)
            .bind(source)
            .execute(&mut *tx)
            .await?;
    } else if let Some(date) = date {
        match cents {
            Some(c) => sqlx::query("UPDATE balance_snapshots SET balance_cents = $3, source = $4 WHERE account_id = $1 AND as_of_date = $2 AND source = 'csv'")
                .bind(account)
                .bind(date)
                .bind(c)
                .bind(source)
                .execute(&mut *tx)
                .await?,
            None => sqlx::query("DELETE FROM balance_snapshots WHERE account_id = $1 AND as_of_date = $2 AND source = 'csv'")
                .bind(account)
                .bind(date)
                .execute(&mut *tx)
                .await?,
        };
    }
    // Combined with a bank's copy: what that one has too comes back from it.
    crate::sync::dedupe::merge(&mut tx).await?;
    income::sources::refresh(&mut tx, cfg.today()).await?;
    tx.commit().await?;
    Ok(removed)
}

pub async fn run(db: &PgPool, cfg: &Config, req: Request) -> Result<ImportResult, ImportError> {
    if !KINDS.contains(&req.kind.as_str()) {
        return failed("kind is transactions or holdings");
    }
    let mut conn = db.acquire().await?;
    let account = manual_account(&mut conn, req.account_id).await?;
    let t = table(&req.csv)?;
    let saved = saved_mapping(&mut conn, account.id, &req.kind).await?;
    drop(conn);
    let lead = what(req.mapping.is_some(), saved.is_some());
    let first_time = saved.is_none();
    let source = req.mapping.clone().or(saved);
    let now = Utc::now();
    let today = cfg.today();
    let mut result = ImportResult {
        kind: req.kind.clone(),
        rows: t.data.len(),
        added: 0,
        updated: 0,
        unchanged: 0,
        holdings: 0,
        errors: vec![],
        balance: None,
        newer_balance: None,
        range: None,
        resulting_balance: None,
        warnings: vec![],
        dry_run: req.dry_run,
        preview: vec![],
    };

    let mut tx = db.begin().await?;
    // Two imports into one account take turns, or each would miss the other's rows.
    sqlx::query("SELECT 1 FROM accounts WHERE id = $1 FOR UPDATE").bind(account.id).execute(&mut *tx).await?;
    let mapping_json: Value;
    if req.kind == "transactions" {
        let m = match &source {
            Some(raw) => mappings::normalize_txn(raw),
            None => mappings::guess_txn(&t.header),
        };
        if let Some(p) = mappings::txn_problem(&m) {
            return failed(format!("{lead} are incomplete: {p}"));
        }
        mapping_json = serde_json::to_value(&m).unwrap();
        if let Some(order) = m.date.as_ref().and_then(|col| wrong_date_order(&t, col, &m.date_order)) {
            let name = if order == "DMY" { "Day/month/year" } else { "Month/day/year" };
            return failed(format!("Some dates only work as {name}. Set “How dates are written” to {name}"));
        }
        let parsed = rows::to_txns(&t.header, &t.data, &m).map_err(ImportError::Failed)?;
        let parsed = rows::ParsedTxns { errors: in_file(&t, parsed.errors), ..parsed };
        result.errors = parsed.errors.iter().map(|e| RowErrorOut { row: e.row, message: e.message.clone() }).collect();
        if let (Some(first), Some(last)) = (parsed.first, parsed.last) {
            result.range = Some(RangeOut { first, last });
        }
        result.preview = parsed.txns.iter().take(8).map(|x| Preview { date: x.posted_date, description: x.description.clone(), amount_cents: x.amount_cents }).collect();
        let bal = match req.balance {
            Some(c) => Some((today, c)),
            None => parsed.latest_balance,
        };
        result.balance = bal.map(|(date, cents)| BalanceOut { date, cents });
        if parsed.txns.is_empty() {
            return failed(first_errors("No rows could be read", &parsed.errors));
        }
        result.warnings = file_warnings(&t);
        result.warnings.extend(warnings(&account.account_type, &t, &m, &parsed.txns, first_time));
        if let Some(w) = opposite_sign_warning(&mut tx, account.id, &parsed.txns).await? {
            result.warnings.push(w);
        }
        // A preview does the whole import and then throws it away, so its numbers are real.
        let (first, last) = (parsed.first.unwrap(), parsed.last.unwrap());
        let before: std::collections::HashSet<Uuid> = ids_of(&mut tx, account.id).await?.into_iter().collect();
        let r = txn_ingest::ingest(&mut tx, account.id, "csv", &parsed.txns, first, last, false, today, now).await?;
        result.added = r.added;
        result.updated = r.updated;
        result.unchanged = parsed.txns.len() as i64 - r.added - r.updated;
        let typed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM transactions t WHERE t.account_id = $1 AND t.source = 'manual' AND EXISTS (SELECT 1 FROM transactions f
               WHERE f.account_id = $1 AND f.source = 'csv' AND f.source_txn_id = ANY($2) AND f.amount_cents = t.amount_cents AND abs(f.posted_date - t.posted_date) <= 2)",
        )
        .bind(account.id)
        .bind(parsed.txns.iter().map(|x| x.source_txn_id.as_str()).collect::<Vec<_>>())
        .fetch_one(&mut *tx)
        .await?;
        if typed > 0 {
            result.warnings.push(format!("{typed} you typed in {} also in this file. {BY_HAND_TOO}", if typed == 1 { "is" } else { "are" }));
        }
        let mut previous = None;
        let mut balance_changed = false;
        if let Some((d, c)) = bal {
            previous = balance_on(&mut tx, account.id, d).await?;
            write_balance(&mut tx, &account, d, c).await?;
            balance_changed = balance_on(&mut tx, account.id, d).await?.map(|b| b.0) != previous.as_ref().map(|p| p.0);
            result.newer_balance = sqlx::query_scalar("SELECT max(as_of_date) FROM balance_snapshots WHERE account_id = $1 AND as_of_date > $2")
                .bind(account.id)
                .bind(d)
                .fetch_one(&mut *tx)
                .await?;
        }
        let added: Vec<Uuid> = ids_of(&mut tx, account.id).await?.into_iter().filter(|id| !before.contains(id)).collect();
        if !added.is_empty() || balance_changed {
            let keys: Vec<&str> = parsed.txns.iter().map(|x| x.source_txn_id.as_str()).collect();
            let contained: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE account_id = $1 AND source_txn_id = ANY($2)")
                .bind(account.id)
                .bind(&keys)
                .fetch_all(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO csv_imports (account_id, transaction_ids, balance_date, previous_balance_cents, previous_balance_source, contained_ids,
                                          file_name, first_date, last_date)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(account.id)
            .bind(&added)
            .bind(bal.map(|(d, _)| d))
            .bind(previous.as_ref().map(|p| p.0))
            .bind(previous.as_ref().map(|p| p.1.clone()))
            .bind(&contained)
            .bind(&req.file_name)
            .bind(first)
            .bind(last)
            .execute(&mut *tx)
            .await?;
        }
        if !req.dry_run {
            // Combined with a bank's copy: that one is what's shown, so it gets the new rows.
            crate::sync::dedupe::merge(&mut tx).await?;
            classifier::classify_range(&mut tx, Some(first), Some(last)).await?;
        }
    } else {
        let m = match &source {
            Some(raw) => mappings::normalize_holdings(raw),
            None => mappings::guess_holdings(&t.header),
        };
        if let Some(p) = mappings::holdings_problem(&m) {
            return failed(format!("{lead} are incomplete: {p}"));
        }
        mapping_json = serde_json::to_value(&m).unwrap();
        let parsed = rows::to_holdings(&t.header, &t.data, &m).map_err(ImportError::Failed)?;
        let parsed = rows::ParsedHoldings { errors: in_file(&t, parsed.errors), ..parsed };
        result.warnings = file_warnings(&t);
        if let Some((day, days)) = parsed.newest_of {
            result.warnings.push(format!("This file has positions from {days} days, the latest {}. {NEWEST_ONLY}", day.format("%b %-d, %Y")));
        }
        result.errors = parsed.errors.iter().map(|e| RowErrorOut { row: e.row, message: e.message.clone() }).collect();
        result.holdings = parsed.holdings.len();
        if parsed.holdings.is_empty() {
            return failed(first_errors("No holdings could be read", &parsed.errors));
        }
        let as_of = req.as_of_date.or(parsed.dated.filter(|d| *d <= today)).unwrap_or(today);
        if as_of > today {
            return failed("Holdings can't be dated in the future");
        }
        let total: i64 = parsed.holdings.iter().map(|h| h.market_value_cents).sum();
        let cents = req.balance.or(if req.balance_from_holdings { Some(total) } else { None });
        result.balance = cents.map(|c| BalanceOut { date: as_of, cents: c });
        result.preview = parsed
            .holdings
            .iter()
            .take(8)
            .map(|h| Preview {
                date: Some(as_of),
                description: format!(
                    "{}{} ({})",
                    h.symbol.as_ref().map(|s| format!("{s} · ")).unwrap_or_default(),
                    h.name,
                    quantities::format(&h.quantity)
                ),
                amount_cents: h.market_value_cents,
            })
            .collect();
        let before: Option<Value> =
            sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(h)) FROM holding_snapshots h WHERE account_id = $1 AND as_of_date = $2")
                .bind(account.id)
                .bind(as_of)
                .fetch_one(&mut *tx)
                .await?;
        let shape = "SELECT jsonb_agg(jsonb_build_array(security_id, quantity, market_value_cents) ORDER BY security_id) FROM holding_snapshots WHERE account_id = $1 AND as_of_date = $2";
        let shape_before: Option<Value> = sqlx::query_scalar(shape).bind(account.id).bind(as_of).fetch_one(&mut *tx).await?;
        holdings_ingest::ingest(&mut tx, account.id, as_of, &parsed.holdings, "csv", now).await?;
        let shape_after: Option<Value> = sqlx::query_scalar(shape).bind(account.id).bind(as_of).fetch_one(&mut *tx).await?;
        let mut previous = None;
        let mut balance_changed = false;
        if let Some(c) = cents {
            previous = balance_on(&mut tx, account.id, as_of).await?;
            write_balance(&mut tx, &account, as_of, c).await?;
            balance_changed = balance_on(&mut tx, account.id, as_of).await?.map(|b| b.0) != previous.as_ref().map(|p| p.0);
        }
        // Importing the same positions again changes nothing, so it isn't another entry to undo.
        if shape_before == shape_after && !balance_changed {
            result.resulting_balance = latest_balance(&mut tx, &account).await?;
            if req.dry_run {
                return Ok(result);
            }
            tx.commit().await?;
            return Ok(result);
        }
        sqlx::query(
            "INSERT INTO csv_imports (account_id, transaction_ids, kind, balance_date, previous_balance_cents, previous_balance_source,
                                      file_name, first_date, last_date, holdings_date, holdings_before)
             VALUES ($1, '{}', 'holdings', $2, $3, $4, $5, $6, $6, $6, $7)",
        )
        .bind(account.id)
        .bind(cents.map(|_| as_of))
        .bind(previous.as_ref().map(|p| p.0))
        .bind(previous.as_ref().map(|p| p.1.clone()))
        .bind(&req.file_name)
        .bind(as_of)
        .bind(before)
        .execute(&mut *tx)
        .await?;
    }

    result.resulting_balance = latest_balance(&mut tx, &account).await?;
    if req.dry_run {
        return Ok(result);
    }
    sqlx::query("UPDATE accounts SET last_new_data_at = now() WHERE id = $1").bind(account.id).execute(&mut *tx).await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM csv_mappings WHERE account_id = $1 AND kind = $2)")
        .bind(account.id)
        .bind(&req.kind)
        .fetch_one(&mut *tx)
        .await?;
    if exists && !req.save_mapping {
        sqlx::query("UPDATE csv_mappings SET last_import_at = now(), updated_at = now() WHERE account_id = $1 AND kind = $2")
            .bind(account.id)
            .bind(&req.kind)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO csv_mappings (account_id, kind, mapping, last_import_at, updated_at) VALUES ($1, $2, $3, now(), now())
             ON CONFLICT (account_id, kind) DO UPDATE SET mapping = excluded.mapping, last_import_at = now(), updated_at = now()",
        )
        .bind(account.id)
        .bind(&req.kind)
        .bind(&mapping_json)
        .execute(&mut *tx)
        .await?;
    }
    // Something was imported, so an account made for this file is a real one now.
    sqlx::query("UPDATE accounts SET pending_import = false WHERE id = $1 AND pending_import").bind(account.id).execute(&mut *tx).await?;
    tx.commit().await?;
    if req.kind == "transactions" && result.added > 0 {
        let mut conn = db.acquire().await?;
        income::sources::refresh(&mut conn, today).await?;
    }
    Ok(result)
}

/// The other day-and-month order, when the file's dates only make sense that way.
fn wrong_date_order(t: &Table, column: &str, chosen: &str) -> Option<&'static str> {
    let at = t.header.iter().position(|h| h == column)?;
    let cells = || t.data.iter().filter_map(|r| r.get(at));
    let other = match chosen {
        "MDY" => "DMY",
        "DMY" => "MDY",
        // Year first, kept from an earlier file: this one has none of those. Its days past the 12th say which it is.
        _ => {
            let reads = |order: &str| cells().filter(|c| csv_file::parse_date(c, order).is_some()).count();
            return match (reads(chosen), reads("MDY"), reads("DMY")) {
                (0, m, d) if m + d > 0 => Some(if d > m { "DMY" } else { "MDY" }),
                _ => None,
            };
        }
    };
    let only = |order: &str, not: &str| cells().any(|c| csv_file::parse_date(c, order).is_some() && csv_file::parse_date(c, not).is_none());
    (only(other, chosen) && !only(chosen, other)).then_some(other)
}

/// Transactions or holdings? Read from the header: a date plus an amount is activity;
/// shares plus a value (and no date) is a list of positions.
pub fn detect_kind(csv: &str) -> Result<&'static str, ImportError> {
    let t = table(csv)?;
    let txn = mappings::guess_txn(&t.header);
    let hold = mappings::guess_holdings(&t.header);
    let looks_like_activity = txn.date.is_some() && (txn.amount.is_some() || txn.debit.is_some() || txn.credit.is_some());
    let looks_like_positions = hold.quantity.is_some() && hold.value.is_some();
    Ok(if looks_like_activity || !looks_like_positions { "transactions" } else { "holdings" })
}

pub struct Inspection {
    pub header: Vec<String>,
    pub sample: Vec<Vec<String>>,
    pub row_count: usize,
    pub saved: bool,
    pub guess: RawMapping,
    /// The day a positions file is from, when it says.
    pub dated: Option<NaiveDate>,
}

/// Header, first rows, and a guessed (or saved) mapping, for the import form.
pub async fn inspect_file(db: &PgPool, account_id: Uuid, kind: &str, csv: &str) -> Result<Inspection, ImportError> {
    if !KINDS.contains(&kind) {
        return failed("kind is transactions or holdings");
    }
    let mut conn = db.acquire().await?;
    let account = manual_account(&mut conn, account_id).await?;
    let t = table(csv)?;
    // Saved choices only help when this file has those columns.
    let saved = saved_mapping(&mut conn, account.id, kind).await?;
    // The same bank's next file writes dates the same way, even if its columns changed.
    let order = saved.as_ref().filter(|_| kind == "transactions").map(|s| mappings::normalize_txn(s).date_order);
    let saved = saved.filter(|s| {
        let fits = |c: &&String| t.header.contains(c);
        if kind == "transactions" {
            mappings::normalize_txn(s).columns().iter().all(fits)
        } else {
            mappings::normalize_holdings(s).columns().iter().all(fits)
        }
    });
    let guess = match &saved {
        Some(s) => s.clone(),
        None if kind == "transactions" => {
            let mut m = mappings::guess_txn(&t.header);
            if let Some(order) = order {
                m.date_order = order;
            }
            if let Some(order) = m.date.as_ref().and_then(|col| wrong_date_order(&t, col, &m.date_order)) {
                m.date_order = order.into();
            }
            // Dates written year-first (2026-09-01) are year-first, whatever else is guessed.
            if let Some(at) = m.date.as_ref().and_then(|col| t.header.iter().position(|h| h == col))
                && t.data.iter().filter_map(|r| r.get(at)).filter(|c| !c.trim().is_empty()).all(|c| csv_file::parse_date(c, "YMD").is_some())
                && t.data.iter().any(|r| r.get(at).is_some_and(|c| !c.trim().is_empty()))
            {
                m.date_order = "YMD".into();
            }
            // A card file that's mostly "money in" lists purchases as positive.
            if account.account_type == "credit_card"
                && rows::to_txns(&t.header, &t.data, &m).is_ok_and(|p| p.txns.len() > 1 && mostly_money_in(&p.txns))
            {
                m.negate = true;
            }
            mappings::txn_raw(&m)
        }
        None => mappings::holdings_raw(&mappings::guess_holdings(&t.header)),
    };
    let dated = if kind == "holdings" { rows::newest_day(&t.header, &t.data) } else { None };
    Ok(Inspection { dated, sample: t.data.iter().take(5).cloned().collect(), row_count: t.data.len(), saved: saved.is_some(), guess, header: t.header })
}

#[cfg(test)]
mod detect_tests {
    use super::detect_kind;

    #[test]
    fn tells_activity_from_positions_by_the_header() {
        assert_eq!(detect_kind("Date,Description,Amount\n01/02/2026,Coffee,-4.50\n").unwrap(), "transactions");
        assert_eq!(detect_kind("Posting Date,Description,Debit,Credit,Balance\n01/02/2026,Coffee,4.50,,100\n").unwrap(), "transactions");
        assert_eq!(detect_kind("Symbol,Description,Quantity,Price,Market Value\nVTI,Total Market,10,250,2500\n").unwrap(), "holdings");
        // A brokerage's activity list also has shares, but it has dates and amounts.
        assert_eq!(detect_kind("Date,Action,Symbol,Quantity,Price,Amount\n01/02/2026,Buy,VTI,1,250,-250\n").unwrap(), "transactions");
        assert!(detect_kind("only a header").is_err());
    }

    #[test]
    fn a_kept_year_first_choice_is_corrected() {
        let t = |rows: &str| super::table(&format!("Date,Description,Amount\n{rows}")).unwrap();
        let ask = |rows: &str| super::wrong_date_order(&t(rows), "Date", "YMD");
        assert_eq!(ask("10/25/2026,Cafe,-4\n"), Some("MDY"));
        assert_eq!(ask("25/10/2026,Cafe,-4\n"), Some("DMY"));
        assert_eq!(ask("2026-10-25,Cafe,-4\n"), None);
    }

    #[test]
    fn reads_utf16_files_and_foreign_headers() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in "Date,Description,Amount\n".encode_utf16() {
            bytes.extend(u.to_le_bytes());
        }
        assert_eq!(super::decode(&bytes), "Date,Description,Amount\n");
        assert_eq!(super::detect_kind("Fecha,Concepto,Importe\n15/12/2026,Supermercado,-23.50\n").unwrap(), "transactions");
        let m = super::mappings::guess_txn(&["Fecha".to_string(), "Concepto".to_string(), "Importe".to_string()]);
        assert_eq!((m.date.as_deref(), m.description.as_deref(), m.amount.as_deref()), (Some("Fecha"), Some("Concepto"), Some("Importe")));
    }
}
