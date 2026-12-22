//! Which column holds what. The import form shows a guess; you confirm it and it is saved per account.

use std::collections::{BTreeMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::csv_file::DATE_ORDERS;

/// Column choices as they arrive from a form or JSON (field -> column name).
pub type RawMapping = BTreeMap<String, String>;


/// One signed amount column, or money-out (debit) and money-in (credit) columns.
/// negate flips signs when the file shows money spent as positive (common for cards).
/// balance is a running balance; the newest row's value becomes the account balance.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TxnMapping {
    pub date: Option<String>,
    pub description: Option<String>,
    pub payee: Option<String>,
    pub memo: Option<String>,
    pub amount: Option<String>,
    pub debit: Option<String>,
    pub credit: Option<String>,
    pub balance: Option<String>,
    #[serde(default)]
    pub negate: bool,
    #[serde(default = "mdy")]
    pub date_order: String,
}

fn mdy() -> String {
    "MDY".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct HoldingsMapping {
    pub symbol: Option<String>,
    pub name: Option<String>,
    pub quantity: Option<String>,
    pub value: Option<String>,
    pub cost_basis: Option<String>,
    pub price: Option<String>,
}

fn clean(m: &RawMapping, k: &str) -> Option<String> {
    m.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn truthy(v: Option<&String>) -> bool {
    matches!(v.map(|s| s.trim().to_lowercase()).as_deref(), Some("1" | "true" | "on" | "yes" | "t"))
}

/// A JSON object (from the API or a saved mapping) to raw strings, with camelCase keys made snake_case.
pub fn raw_from_json(v: &Value) -> RawMapping {
    let mut out = RawMapping::new();
    if let Some(obj) = v.as_object() {
        for (k, val) in obj {
            let mut key = String::new();
            for ch in k.chars() {
                if ch.is_ascii_uppercase() {
                    key.push('_');
                    key.push(ch.to_ascii_lowercase());
                } else {
                    key.push(ch);
                }
            }
            let s = match val {
                Value::Null => continue,
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                other => other.to_string(),
            };
            out.insert(key, s);
        }
    }
    out
}

pub fn txn_raw(m: &TxnMapping) -> RawMapping {
    raw_from_json(&serde_json::to_value(m).unwrap())
}

pub fn holdings_raw(m: &HoldingsMapping) -> RawMapping {
    raw_from_json(&serde_json::to_value(m).unwrap())
}

pub fn normalize_txn(m: &RawMapping) -> TxnMapping {
    TxnMapping {
        date: clean(m, "date"),
        description: clean(m, "description"),
        payee: clean(m, "payee"),
        memo: clean(m, "memo"),
        amount: clean(m, "amount"),
        debit: clean(m, "debit"),
        credit: clean(m, "credit"),
        balance: clean(m, "balance"),
        negate: truthy(m.get("negate")),
        date_order: clean(m, "date_order").unwrap_or_else(mdy),
    }
}

impl TxnMapping {
    pub fn columns(&self) -> Vec<&String> {
        [&self.date, &self.description, &self.payee, &self.memo, &self.amount, &self.debit, &self.credit, &self.balance]
            .into_iter()
            .flatten()
            .collect()
    }
}

impl HoldingsMapping {
    pub fn columns(&self) -> Vec<&String> {
        [&self.symbol, &self.name, &self.quantity, &self.value, &self.cost_basis, &self.price].into_iter().flatten().collect()
    }
}

/// None when complete, otherwise the first problem.
pub fn txn_problem(m: &TxnMapping) -> Option<&'static str> {
    if m.date.is_none() {
        return Some("Choose the date column");
    }
    if m.amount.is_none() && m.debit.is_none() && m.credit.is_none() {
        return Some("Choose an amount column, or money-out and money-in columns");
    }
    if !DATE_ORDERS.contains(&m.date_order.as_str()) {
        return Some("Pick a date order");
    }
    if m.columns().iter().any(|c| c.chars().count() > 200) {
        return Some("Column names are at most 200 characters");
    }
    None
}

pub fn normalize_holdings(m: &RawMapping) -> HoldingsMapping {
    HoldingsMapping {
        symbol: clean(m, "symbol"),
        name: clean(m, "name"),
        quantity: clean(m, "quantity"),
        value: clean(m, "value"),
        cost_basis: clean(m, "cost_basis"),
        price: clean(m, "price"),
    }
}

pub fn holdings_problem(m: &HoldingsMapping) -> Option<&'static str> {
    if m.name.is_none() {
        return Some("Choose the name column");
    }
    if m.quantity.is_none() {
        return Some("Choose the quantity column");
    }
    if m.value.is_none() {
        return Some("Choose the value column");
    }
    None
}

fn norm(h: &str) -> String {
    // "Débit" and "Debit" are the same column.
    let fold = |c: char| match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        c => c,
    };
    let lower = h.to_lowercase();
    let replaced: String = lower.chars().map(fold).map(|c| if c.is_ascii_lowercase() { c } else { ' ' }).collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn pick(header: &[String], taken: &mut HashSet<String>, patterns: &[&str]) -> Option<String> {
    for p in patterns {
        let re = Regex::new(p).unwrap();
        if let Some(found) = header.iter().find(|h| !taken.contains(*h) && re.is_match(&norm(h))) {
            taken.insert(found.clone());
            return Some(found.clone());
        }
    }
    None
}

/// A first guess from the header row.
pub fn guess_txn(header: &[String]) -> TxnMapping {
    let mut taken = HashSet::new();
    let date = pick(header, &mut taken, &["^post(ed|ing)? date$", "^(transaction |trans )?date$", "date", "^(fecha|datum|buchungstag|buchungsdatum|buchung|data|valuta|wertstellung)( .*)?$"]);
    let balance = pick(header, &mut taken, &["balance", r"\bbal\b", "^(saldo|solde|kontostand)( .*)?$"]);
    let debit = pick(header, &mut taken, &["^(debit|withdrawal|withdrawals|money out|charge|charges)( amount)?$", "^(cargo|cargos|debe|soll|debit|retrait|retraits|dare|addebito|addebiti|uscite)( .*)?$"]);
    let credit = pick(header, &mut taken, &["^(credit|deposit|deposits|money in|payment|payments)( amount)?$", "^(abono|abonos|haber|haben|credit|depot|depots|avere|accredito|accrediti|entrate)( .*)?$"]);
    let amount = if debit.is_some() || credit.is_some() { None } else { pick(header, &mut taken, &["^(transaction )?amount$", "amount|amt", "total paid|amount paid|^paid$", "^(importe|monto|betrag|montant|importo|valor)$"]) };
    let description = pick(
        header,
        &mut taken,
        &["^description$", "^(transaction )?(description|details)$", "^(action|transaction|type)$", "description|details|narrative", "^(auftraggeber|empfanger|beguenstigter|begunstigter)( .*)?$", "^(concepto|descripcion|beschreibung|verwendungszweck|buchungstext|libelle|descrizione|descricao)$", "^name$", "merchant", "payee", "memo"],
    );
    let payee = pick(header, &mut taken, &["^(payee|merchant)( name)?$", "^security( description| name)?$"]);
    let memo = pick(header, &mut taken, &["^memo$|^notes?$"]);
    TxnMapping { date, description, payee, memo, amount, debit, credit, balance, negate: false, date_order: mdy() }
}

pub fn guess_holdings(header: &[String]) -> HoldingsMapping {
    let mut taken = HashSet::new();
    let symbol = pick(header, &mut taken, &["^(symbol|ticker)$", "symbol|ticker", "^(simbolo|symbole|kurzel|isin)$"]);
    let quantity = pick(header, &mut taken, &["^(quantity|shares|units)$", "quantity|shares|units|qty", "^(cantidad|titulos|participaciones|acciones|stuck|stuckzahl|anzahl|bestand|quantite|parts|nombre de (parts|titres)|quantita|quantidade)$"]);
    let cost_basis = pick(header, &mut taken, &["cost basis|^cost$|total cost", "^(coste|costo|kaufwert|einstandswert|cout|prix de revient)( .*)?$"]);
    let value = pick(header, &mut taken, &["^(market|current) value$", "market value|current value", "^value$", "value|balance", "^(valor|marktwert|kurswert|gesamtwert|wert|valeur|valorisation|controvalore|valore)( .*)?$"]);
    let price = pick(header, &mut taken, &["^(last |current |share )?price$", "price|nav", "^(precio|kurs|preis|cours|prix|prezzo|preco)( .*)?$"]);
    let name = pick(header, &mut taken, &["^(description|name|security|fund|investment)( name)?$", "description|name|fund|security|investment", "^(nombre|bezeichnung|wertpapier|nom|libelle|titre|descripcion|beschreibung|nome|fondo|fonds|titolo)( .*)?$"]);
    HoldingsMapping { symbol, name, quantity, value, cost_basis, price }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_columns_from_common_headers() {
        let h: Vec<String> = ["Posting Date", "Description", "Debit", "Credit", "Balance"].iter().map(|s| s.to_string()).collect();
        let m = guess_txn(&h);
        assert_eq!(m.date.as_deref(), Some("Posting Date"));
        assert_eq!(m.debit.as_deref(), Some("Debit"));
        assert_eq!(m.credit.as_deref(), Some("Credit"));
        assert_eq!(m.balance.as_deref(), Some("Balance"));
        assert!(m.amount.is_none());
        let h: Vec<String> = ["Symbol", "Description", "Shares", "Price", "Market Value", "Cost Basis"].iter().map(|s| s.to_string()).collect();
        let m = guess_holdings(&h);
        assert_eq!(m.value.as_deref(), Some("Market Value"));
        assert_eq!(m.name.as_deref(), Some("Description"));
    }

    #[test]
    fn guesses_columns_in_other_languages() {
        let h = |cols: &[&str]| cols.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let m = guess_txn(&h(&["Date", "Libellé", "Débit", "Crédit", "Solde"]));
        assert_eq!((m.description.as_deref(), m.debit.as_deref(), m.credit.as_deref(), m.balance.as_deref()), (Some("Libellé"), Some("Débit"), Some("Crédit"), Some("Solde")));
        let m = guess_txn(&h(&["Data", "Descrizione", "Dare", "Avere", "Saldo"]));
        assert_eq!((m.date.as_deref(), m.debit.as_deref(), m.credit.as_deref(), m.balance.as_deref()), (Some("Data"), Some("Dare"), Some("Avere"), Some("Saldo")));
        let m = guess_holdings(&h(&["Bezeichnung", "Stück", "Kurs", "Kurswert (EUR)"]));
        assert_eq!((m.name.as_deref(), m.quantity.as_deref(), m.price.as_deref(), m.value.as_deref()), (Some("Bezeichnung"), Some("Stück"), Some("Kurs"), Some("Kurswert (EUR)")));
        let m = guess_holdings(&h(&["Nombre", "Títulos", "Precio", "Valor de mercado", "Coste"]));
        assert_eq!((m.name.as_deref(), m.quantity.as_deref(), m.value.as_deref(), m.cost_basis.as_deref()), (Some("Nombre"), Some("Títulos"), Some("Valor de mercado"), Some("Coste")));
    }

    #[test]
    fn guesses_brokerage_activity_and_loan_histories() {
        let h = |cols: &[&str]| cols.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let m = guess_txn(&h(&["Run Date", "Action", "Symbol", "Security Description", "Quantity", "Price ($)", "Amount ($)"]));
        assert_eq!(m.description.as_deref(), Some("Action"), "what happened beats the fund's name");
        assert_eq!(m.payee.as_deref(), Some("Security Description"));
        assert_eq!(m.amount.as_deref(), Some("Amount ($)"));
        let m = guess_txn(&h(&["Payment Date", "Principal", "Interest", "Total Paid", "Remaining Balance"]));
        assert_eq!(m.amount.as_deref(), Some("Total Paid"));
        assert_eq!(m.balance.as_deref(), Some("Remaining Balance"));
        assert!(txn_problem(&m).is_none(), "a file with no text column is still importable");
    }
}
