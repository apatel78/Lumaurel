//! Turns data rows into transactions or holdings.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::csv_file;
use super::mappings::{HoldingsMapping, TxnMapping};
use crate::providers::{Holding, Txn};

/// A sum line at the bottom of a file, not a fund whose name starts with "Total" (Total Stock Market Index).
static TOTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\A(grand |account |portfolio )?totals?( (account|portfolio|market))?( (value|assets|holdings|positions|securities|balance))?( (for|of) .*)?[ :*]*\z").unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

#[derive(Clone, Debug)]
pub struct RowError {
    pub row: usize,
    pub message: String,
}

pub struct ParsedTxns {
    pub txns: Vec<Txn>,
    pub errors: Vec<RowError>,
    pub latest_balance: Option<(NaiveDate, i64)>,
    pub first: Option<NaiveDate>,
    pub last: Option<NaiveDate>,
}

pub struct ParsedHoldings {
    pub holdings: Vec<Holding>,
    pub errors: Vec<RowError>,
    /// The file lists positions on several days: only the newest one's were read.
    pub newest_of: Option<(NaiveDate, usize)>,
    /// The day these positions are from, when the file says.
    pub dated: Option<NaiveDate>,
}

/// The day of each row, when the file has a column that says so.
fn row_dates(header: &[String], data: &[Vec<String>]) -> Option<Vec<Option<NaiveDate>>> {
    let at = header.iter().position(|h| matches!(h.trim().to_lowercase().as_str(), "date" | "as of" | "as of date" | "position date"))?;
    let order = csv_file::DATE_ORDERS.iter().max_by_key(|o| data.iter().filter(|r| r.get(at).is_some_and(|c| csv_file::parse_date(c, o).is_some())).count())?;
    Some(data.iter().map(|r| r.get(at).and_then(|c| csv_file::parse_date(c, order))).collect())
}

/// How many accounts a file covers, when it says ("Account" in our own export, "Account Number" at Fidelity).
pub fn accounts_in(header: &[String], data: &[Vec<String>]) -> usize {
    let Some(at) = ["account number", "account", "account name"].iter().find_map(|w| header.iter().position(|h| h.trim().to_lowercase() == *w)) else { return 0 };
    data.iter().filter_map(|r| r.get(at)).map(|c| c.trim()).filter(|c| !c.is_empty() && c.len() <= 80 && !TOTAL.is_match(c)).collect::<std::collections::HashSet<_>>().len()
}

/// Errors when a mapped column is missing, so a changed export is noticed.
pub fn check_columns(header: &[String], names: &[&String]) -> Result<(), String> {
    let missing: Vec<String> = names.iter().filter(|n| !header.contains(n)).map(|n| format!("\"{n}\"")).collect();
    if missing.is_empty() { Ok(()) } else { Err(format!("The file is missing {}", missing.join(", "))) }
}

struct Getter {
    at: HashMap<String, usize>,
}

impl Getter {
    fn new(header: &[String]) -> Self {
        let mut at = HashMap::new();
        for (i, h) in header.iter().enumerate() {
            at.entry(h.clone()).or_insert(i);
        }
        Getter { at }
    }

    fn get(&self, row: &[String], name: &Option<String>) -> Result<String, String> {
        let Some(name) = name else { return Ok(String::new()) };
        let i = self.at.get(name).ok_or_else(|| format!("The file has no \"{name}\" column"))?;
        // Our own export puts a ' before text a spreadsheet would run as a formula.
        let cell = row.get(*i).map(|c| c.trim()).unwrap_or_default();
        Ok(cell.strip_prefix('\'').filter(|c| c.starts_with(['=', '+', '-', '@'])).unwrap_or(cell).to_string())
    }
}

fn raw(header: &[String], row: &[String]) -> Value {
    let mut m = Map::new();
    for (j, h) in header.iter().enumerate() {
        let cell: String = row.get(j).map(|c| c.chars().take(500).collect()).unwrap_or_default();
        m.insert(h.chars().take(100).collect(), Value::String(cell));
    }
    Value::Object(m)
}

/// Each row's id hashes its date, amount and description plus how many identical rows came
/// before it, so importing an overlapping or repeated file never creates duplicates while two
/// genuine identical charges on one day are both kept.
pub fn to_txns(header: &[String], data: &[Vec<String>], m: &TxnMapping) -> Result<ParsedTxns, String> {
    check_columns(header, &m.columns())?;
    let get = Getter::new(header);
    let mut out = ParsedTxns { txns: vec![], errors: vec![], latest_balance: None, first: None, last: None };
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut balances: Vec<(usize, NaiveDate, i64, i64)> = vec![];
    // Debit and credit columns come with or without minus signs. When most amounts in one have the same sign, one with
    // the other sign is the opposite: a refund among the debits.
    let turned = |col: &Option<String>| -> bool {
        let (mut plus, mut minus) = (0, 0);
        for c in data.iter().filter_map(|r| csv_file::parse_money(&get.get(r, col).ok()?).ok()?) {
            if c > 0 { plus += 1 } else if c < 0 { minus += 1 }
        }
        minus > 0 && minus >= plus
    };
    let (debit_sign, credit_sign) = (if turned(&m.debit) { -1 } else { 1 }, if turned(&m.credit) { -1 } else { 1 });
    for (i, row) in data.iter().enumerate() {
        let r: Result<(), String> = (|| {
            let date_cell = get.get(row, &m.date)?;
            let date = csv_file::parse_date(&date_cell, &m.date_order).ok_or_else(|| format!("Unreadable date \"{date_cell}\""))?;
            let cents = if m.amount.is_some() {
                csv_file::parse_money(&get.get(row, &m.amount)?)?
            } else {
                let out_c = csv_file::parse_money(&get.get(row, &m.debit)?)?;
                let in_c = csv_file::parse_money(&get.get(row, &m.credit)?)?;
                if out_c.is_none() && in_c.is_none() { None } else { Some(in_c.unwrap_or(0) * credit_sign - out_c.unwrap_or(0) * debit_sign) }
            };
            let mut cents = cents.ok_or("No amount")?;
            if m.negate {
                cents = -cents;
            }
            let mut description = get.get(row, &m.description)?;
            let payee = get.get(row, &m.payee)?;
            if description.is_empty() {
                description = payee.clone();
            }
            // A file with no text column at all (a loan's payment history) gets a plain word.
            if description.is_empty() && m.description.is_none() && m.payee.is_none() {
                description = "Transaction".into();
            }
            if description.is_empty() {
                return Err("No description".into());
            }
            if TOTAL.is_match(&description) {
                return Err("Looks like a total, not a transaction".into());
            }
            let memo = get.get(row, &m.memo)?;
            let base = format!("{date}|{cents}|{}", SPACES.replace_all(&description, " ").to_uppercase());
            let n = seen.entry(base.clone()).or_insert(0);
            let hash = hex::encode(Sha256::digest(format!("{base}|{n}").as_bytes()));
            *n += 1;
            out.txns.push(Txn {
                source_txn_id: format!("csv:{}", &hash[..32]),
                posted_date: Some(date),
                transacted_date: None,
                amount_cents: cents,
                description,
                payee: Some(payee).filter(|p| !p.is_empty()),
                memo: Some(memo).filter(|p| !p.is_empty()),
                pending: false,
                raw: Some(raw(header, row)),
            });
            out.first = Some(out.first.map_or(date, |f| f.min(date)));
            out.last = Some(out.last.map_or(date, |l| l.max(date)));
            if m.balance.is_some()
                && let Some(b) = csv_file::parse_money(&get.get(row, &m.balance)?)?
            {
                balances.push((i, date, b, cents));
            }
            Ok(())
        })();
        if let Err(message) = r {
            out.errors.push(RowError { row: i + 2, message });
        }
    }
    // The balance after the newest day's last row: the bottom one in an oldest-first file,
    // the top one in a newest-first file.
    let oldest_first = match balances.first().zip(balances.last()) {
        Some((f, l)) if f.1 != l.1 => f.1 < l.1,
        // All one day: each balance is the one before it plus that row's amount, in one direction or the other.
        _ => balances.windows(2).filter(|w| w[1].2 == w[0].2 + w[1].3).count() > balances.windows(2).filter(|w| w[0].2 == w[1].2 + w[0].3).count(),
    };
    if let Some(newest) = balances.iter().map(|b| b.1).max() {
        let day = balances.iter().filter(|b| b.1 == newest);
        let pick = if oldest_first { day.max_by_key(|b| b.0) } else { day.min_by_key(|b| b.0) };
        out.latest_balance = pick.map(|b| (b.1, b.2));
    }
    Ok(out)
}

static CASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(money market|cash|sweep|core position)\b").unwrap());

/// The latest day a positions file is from, when it says.
pub fn newest_day(header: &[String], data: &[Vec<String>]) -> Option<NaiveDate> {
    row_dates(header, data)?.into_iter().flatten().max()
}

/// A positions file to holdings; total rows are skipped. Cash is often listed with a value
/// and no share count, and counts as one share per dollar.
pub fn to_holdings(header: &[String], data: &[Vec<String>], m: &HoldingsMapping) -> Result<ParsedHoldings, String> {
    check_columns(header, &m.columns())?;
    let get = Getter::new(header);
    let mut out = ParsedHoldings { holdings: vec![], errors: vec![], newest_of: None, dated: None };
    let dates = row_dates(header, data);
    let days: std::collections::BTreeSet<NaiveDate> = dates.iter().flatten().flatten().copied().collect();
    let newest = days.last().copied().filter(|_| days.len() > 1);
    out.dated = days.last().copied();
    out.newest_of = newest.map(|d| (d, days.len()));
    for (i, row) in data.iter().enumerate() {
        if newest.is_some() && dates.as_ref().and_then(|d| d[i]) != newest {
            continue;
        }
        let r: Result<(), String> = (|| {
            let symbol_cell = get.get(row, &m.symbol)?;
            let mut name = get.get(row, &m.name)?;
            if name.is_empty() {
                name = symbol_cell.clone();
            }
            let qty = csv_file::parse_quantity(&get.get(row, &m.quantity)?)?;
            let value = csv_file::parse_money(&get.get(row, &m.value)?)?;
            let Some(value) = value else { return Ok(()) };
            // A fund can be called "Total Market"; a sum has no share count.
            if name.is_empty() || (TOTAL.is_match(&name) && qty.is_none()) {
                return Ok(());
            }
            let cash = symbol_cell.ends_with("**") || CASH.is_match(&name);
            let qty = match qty {
                Some(q) => q,
                None if cash => Decimal::new(value, 2),
                None => return Err(format!("No share count for {name}, so it was left out")),
            };
            let symbol = symbol_cell.trim_end_matches('*').to_uppercase();
            let price = if m.price.is_some() { csv_file::parse_money(&get.get(row, &m.price)?)? } else { None };
            let cost = if m.cost_basis.is_some() { csv_file::parse_money(&get.get(row, &m.cost_basis)?)? } else { None };
            out.holdings.push(Holding {
                source_holding_id: if symbol.is_empty() { name.clone() } else { symbol.clone() },
                symbol: Some(symbol).filter(|s| !s.is_empty()),
                name,
                quantity: qty,
                price_cents: price,
                market_value_cents: value,
                cost_basis_cents: cost,
                currency: "USD".into(),
            });
            Ok(())
        })();
        if let Err(message) = r {
            out.errors.push(RowError { row: i + 2, message });
        }
    }
    Ok(out)
}
