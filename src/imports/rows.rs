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
        Ok(row.get(*i).map(|c| c.trim().to_string()).unwrap_or_default())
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
    let mut balances: Vec<(usize, NaiveDate, i64)> = vec![];
    for (i, row) in data.iter().enumerate() {
        let r: Result<(), String> = (|| {
            let date_cell = get.get(row, &m.date)?;
            let date = csv_file::parse_date(&date_cell, &m.date_order).ok_or_else(|| format!("Unreadable date \"{date_cell}\""))?;
            let cents = if m.amount.is_some() {
                csv_file::parse_money(&get.get(row, &m.amount)?)?
            } else {
                let out_c = csv_file::parse_money(&get.get(row, &m.debit)?)?;
                let in_c = csv_file::parse_money(&get.get(row, &m.credit)?)?;
                // Either column may be written with or without a minus sign.
                if out_c.is_none() && in_c.is_none() { None } else { Some(in_c.unwrap_or(0).abs() - out_c.unwrap_or(0).abs()) }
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
                balances.push((i, date, b));
            }
            Ok(())
        })();
        if let Err(message) = r {
            out.errors.push(RowError { row: i + 2, message });
        }
    }
    // The balance after the newest day's last row: the bottom one in an oldest-first file,
    // the top one in a newest-first file.
    let oldest_first = balances.first().zip(balances.last()).is_some_and(|(f, l)| f.1 < l.1);
    if let Some(newest) = balances.iter().map(|b| b.1).max() {
        let day = balances.iter().filter(|b| b.1 == newest);
        let pick = if oldest_first { day.max_by_key(|b| b.0) } else { day.min_by_key(|b| b.0) };
        out.latest_balance = pick.map(|b| (b.1, b.2));
    }
    Ok(out)
}

static CASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(money market|cash|sweep|core position)\b").unwrap());

/// A positions file to holdings; total rows are skipped. Cash is often listed with a value
/// and no share count, and counts as one share per dollar.
pub fn to_holdings(header: &[String], data: &[Vec<String>], m: &HoldingsMapping) -> Result<ParsedHoldings, String> {
    check_columns(header, &m.columns())?;
    let get = Getter::new(header);
    let mut out = ParsedHoldings { holdings: vec![], errors: vec![] };
    for (i, row) in data.iter().enumerate() {
        let r: Result<(), String> = (|| {
            let symbol_cell = get.get(row, &m.symbol)?;
            let mut name = get.get(row, &m.name)?;
            if name.is_empty() {
                name = symbol_cell.clone();
            }
            let qty = csv_file::parse_quantity(&get.get(row, &m.quantity)?)?;
            let value = csv_file::parse_money(&get.get(row, &m.value)?)?;
            let Some(value) = value else { return Ok(()) };
            if name.is_empty() || TOTAL.is_match(&name) {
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
