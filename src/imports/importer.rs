//! Imports a CSV export into a manual account. Duplicate-safe: the same or an
//! overlapping file can be imported again.

use chrono::{NaiveDate, Utc};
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
use crate::providers::quantities;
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
    pub range: Option<RangeOut>,
    pub dry_run: bool,
    pub preview: Vec<Preview>,
}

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
    let rows = csv_file::parse(csv);
    if rows.len() < 2 {
        return failed("The file has no data rows");
    }
    // Bank exports have a dozen or so columns; huge headers or row counts are malformed or hostile.
    if rows[0].len() > MAX_COLUMNS {
        return failed(format!("The file has more than {MAX_COLUMNS} columns"));
    }
    if rows.len() > MAX_ROWS + 1 {
        return failed(format!("The file has more than {MAX_ROWS} rows; split it into smaller files"));
    }
    Ok(csv_file::split_header(rows))
}

/// Text of an uploaded file: UTF-8, or Windows-1252 as banks often send.
pub fn decode(bytes: &[u8]) -> String {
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
        range: None,
        dry_run: req.dry_run,
        preview: vec![],
    };

    let mut tx = db.begin().await?;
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
        let parsed = rows::to_txns(&t.header, &t.data, &m).map_err(ImportError::Failed)?;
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
        if !req.dry_run {
            let (first, last) = (parsed.first.unwrap(), parsed.last.unwrap());
            let r = txn_ingest::ingest(&mut tx, account.id, "csv", &parsed.txns, first, last, today, now).await?;
            result.added = r.added;
            result.updated = r.updated;
            result.unchanged = parsed.txns.len() as i64 - r.added - r.updated;
            if let Some((d, c)) = bal {
                write_balance(&mut tx, &account, d, c).await?;
            }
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
        result.errors = parsed.errors.iter().map(|e| RowErrorOut { row: e.row, message: e.message.clone() }).collect();
        result.holdings = parsed.holdings.len();
        if parsed.holdings.is_empty() {
            return failed(first_errors("No holdings could be read", &parsed.errors));
        }
        let as_of = req.as_of_date.unwrap_or(today);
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
        if !req.dry_run {
            holdings_ingest::ingest(&mut tx, account.id, as_of, &parsed.holdings, "csv", now).await?;
            if let Some(c) = cents {
                write_balance(&mut tx, &account, as_of, c).await?;
            }
        }
    }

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
    tx.commit().await?;
    if req.kind == "transactions" && result.added > 0 {
        let mut conn = db.acquire().await?;
        income::sources::refresh(&mut conn, today).await?;
    }
    Ok(result)
}

pub struct Inspection {
    pub header: Vec<String>,
    pub sample: Vec<Vec<String>>,
    pub row_count: usize,
    pub saved: bool,
    pub guess: RawMapping,
}

/// Header, first rows, and a guessed (or saved) mapping, for the import form.
pub async fn inspect_file(db: &PgPool, account_id: Uuid, kind: &str, csv: &str) -> Result<Inspection, ImportError> {
    if !KINDS.contains(&kind) {
        return failed("kind is transactions or holdings");
    }
    let mut conn = db.acquire().await?;
    let account = manual_account(&mut conn, account_id).await?;
    let t = table(csv)?;
    let saved = saved_mapping(&mut conn, account.id, kind).await?;
    let guess = match &saved {
        Some(s) => s.clone(),
        None if kind == "transactions" => mappings::txn_raw(&mappings::guess_txn(&t.header)),
        None => mappings::holdings_raw(&mappings::guess_holdings(&t.header)),
    };
    Ok(Inspection { sample: t.data.iter().take(5).cloned().collect(), row_count: t.data.len(), saved: saved.is_some(), guess, header: t.header })
}
