//! What Settings → Export Data downloads: a spreadsheet with a tab for each thing, or one of them as CSV.
//! Every figure comes from what the app's own pages use, so the file and the app agree. Hidden accounts are left out.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{Datelike, Days, NaiveDate};
use regex::Regex;
use rust_xlsxwriter::{Format, FormatAlign, FormatBorder, Workbook, XlsxError};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::contributions::{self as contrib, Family, Prefs};
use crate::income::sources;
use crate::investments::{activity, names, performance, report};
use crate::ledger::search::Search;
use crate::models::{self, Account, Category, INVESTMENT_TYPES, LIABILITIES, TxnRow};
use crate::util::{add_months, month_end, month_start};
use crate::{apy, money, recurring, spending, ui};

/// Excel takes no more than this in one cell.
const LONGEST: usize = 32_767;

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Blank,
    Text(String),
    Cents(i64),
    Number(f64),
    /// 0.05 is 5%.
    Percent(f64),
    Date(NaiveDate),
}
use Cell::{Blank, Cents, Date, Number, Percent};

fn text(s: impl Into<String>) -> Cell {
    let s = s.into();
    if s.is_empty() { Blank } else { Cell::Text(s) }
}
fn cents(c: Option<i64>) -> Cell {
    c.map_or(Blank, Cents)
}
fn yes(b: bool) -> Cell {
    if b { text("Yes") } else { Blank }
}

pub struct Sheet {
    pub name: &'static str,
    /// Each column's heading and width in characters.
    pub columns: Vec<(String, f64)>,
    pub rows: Vec<Vec<Cell>>,
    /// Rows that add up others: bold in the spreadsheet, left out of a CSV.
    pub totals: BTreeSet<usize>,
    /// Columns that stay put when scrolling sideways.
    pub frozen: u16,
}

impl Sheet {
    fn new(name: &'static str, columns: &[(&str, u8)]) -> Sheet {
        Sheet { name, columns: columns.iter().map(|(n, w)| (n.to_string(), f64::from(*w))).collect(), rows: vec![], totals: BTreeSet::new(), frozen: 0 }
    }
    fn total(&mut self, row: Vec<Cell>) {
        self.totals.insert(self.rows.len());
        self.rows.push(row);
    }
}

/// Further back than anything goes, for a query that needs a first day.
fn ever() -> NaiveDate {
    NaiveDate::from_ymd_opt(1900, 1, 1).expect("a day")
}

/// The days asked for, both included. None: as far as there is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Range {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

impl Range {
    /// The last day, but not one that hasn't come.
    fn end(&self, today: NaiveDate) -> NaiveDate {
        self.to.map_or(today, |t| t.min(today))
    }
    /// The day to look back from: None is now.
    fn past(&self, today: NaiveDate) -> Option<NaiveDate> {
        self.to.filter(|t| *t < today)
    }
}

async fn shown_accounts(db: &mut PgConnection) -> sqlx::Result<Vec<Account>> {
    Ok(Account::all(db).await?.into_iter().filter(|a| !a.hidden && a.duplicate_of.is_none()).collect())
}

// ---- Tabs ---------------------------------------------------------------------------

/// A list of transactions, oldest first. A split one is a row for each part; with categories asked for, only its parts in those.
pub async fn transactions(db: &mut PgConnection, search: &Search) -> sqlx::Result<(Sheet, Vec<TxnRow>)> {
    type Part = (Uuid, i64, Option<i64>, Option<String>);
    let mut rows = search.all(db).await?;
    rows.reverse();
    let ids: Vec<Uuid> = rows.iter().filter(|r| r.split_count > 0).map(|r| r.id).collect();
    let mut parts: HashMap<Uuid, Vec<Part>> = HashMap::new();
    for p in sqlx::query_as::<_, Part>("SELECT transaction_id, amount_cents, category_id, note FROM transaction_splits WHERE transaction_id = ANY($1) ORDER BY transaction_id, position")
        .bind(&ids)
        .fetch_all(&mut *db)
        .await?
    {
        parts.entry(p.0).or_default().push(p);
    }
    let sources: HashMap<Uuid, String> =
        sqlx::query_as("SELECT id, source FROM transactions WHERE id = ANY($1)").bind(rows.iter().map(|r| r.id).collect::<Vec<_>>()).fetch_all(&mut *db).await?.into_iter().collect();
    let accounts: HashMap<Uuid, String> = Account::all(&mut *db).await?.into_iter().map(|a| (a.id, a.name())).collect();
    let categories: HashMap<i64, Category> = Category::all(&mut *db).await?.into_iter().map(|c| (c.id, c)).collect();
    let name = |id: &i64| categories.get(id).map(|c| c.name.clone()).unwrap_or_default();
    let picked = search.uncategorized || !search.categories.is_empty();
    let wanted = |c: Option<i64>| c.map_or(search.uncategorized, |c| search.categories.contains(&c));
    let (first, last) = (rows.first().map_or(ever(), |r| r.posted_date), rows.last().map_or(ever(), |r| r.posted_date));
    let spent: HashSet<(Uuid, Option<i64>)> = spending::counted(db, first, last).await?.into_iter().collect();
    let earned: HashSet<(Uuid, Option<i64>)> = sources::counted(db, first, last).await?.into_iter().collect();
    let mut s = Sheet::new(
        "Transactions",
        &[("Date", 12), ("Account", 24), ("Institution", 18), ("Merchant", 30), ("Amount", 13), ("Category", 22), ("Transaction type", 16), ("Counts as", 20), ("Trip", 18), ("Note", 24), ("Also in", 18), ("Split", 7),
          ("Pending", 9), ("Bank description", 44), ("Source", 11), ("Id", 38), ("Account id", 38)],
    );
    for r in &rows {
        let mut row = |amount: i64, category: Option<i64>, kind: &str, note: Option<&String>, split: bool| {
            let filed = match category {
                Some(c) => text(name(&c)),
                // Nobody files a transfer or a trade, so a blank there isn't something missing.
                None if matches!(kind, "transfer" | "investment") => Blank,
                None => text("Uncategorized"),
            };
            let also: Vec<String> = if split { vec![] } else { r.also_category_ids.iter().map(name).collect() };
            let counts = match category {
                // Only here because it's also in a category you asked for: its money is counted in its own.
                _ if picked && !split && !wanted(category) => format!("Counted in {}", category.as_ref().map_or("Uncategorized".into(), name)),
                _ if spent.contains(&(r.id, category)) => "Spending".into(),
                _ if earned.contains(&(r.id, category)) => "Income".into(),
                _ => "Not counted".into(),
            };
            s.rows.push(vec![
                Date(r.posted_date), text(accounts.get(&r.account_id).unwrap_or(&r.account_name)), text(&r.account_institution), text(r.title()), Cents(amount), filed, text(ui::capitalize(kind)), text(counts),
                text(r.trip_name.clone().unwrap_or_default()), text(note.cloned().unwrap_or_default()), text(also.join(", ")), yes(split), yes(r.pending), text(&r.description_raw),
                text(sources.get(&r.id).map_or("", |s| source_label(s))), text(r.id.to_string()), text(r.account_id.to_string()),
            ]);
        };
        match parts.get(&r.id) {
            Some(list) => {
                for (_, amount, category, note) in list.iter().filter(|p| !picked || wanted(p.2)) {
                    // A part without a category of its own is in the whole one's, as Spending has it.
                    let category = &category.or(r.category_id);
                    let kind = part_kind(&r.kind, category.and_then(|c| categories.get(&c)).map(|c| c.kind.as_str()), *amount);
                    row(*amount, *category, kind, note.as_ref().or(r.note.as_ref()), true);
                }
            }
            None => row(r.amount_cents, r.category_id, &r.kind, r.note.as_ref(), false),
        }
    }
    Ok((s, rows))
}

/// Where a row came from, in the app's words.
fn source_label(source: &str) -> &str {
    match source {
        "simplefin" | "plaid" => models::provider_label(source),
        "csv" | "import" => "CSV",
        "manual" => "You",
        other => other,
    }
}

/// What one part of a split is: a paycheck's health insurance is an expense, not income.
fn part_kind<'a>(whole: &'a str, category: Option<&'a str>, amount: i64) -> &'a str {
    match category {
        Some("expense") if matches!(whole, "expense" | "fee" | "refund") => whole,
        Some("expense") => if amount > 0 { "refund" } else { "expense" },
        Some("income") if matches!(whole, "income" | "interest") => whole,
        Some(other) => other,
        None => whole,
    }
}

/// What each category came to each month, as Spending and Income count it.
pub async fn by_month(db: &mut PgConnection, range: Range, today: NaiveDate) -> sqlx::Result<Sheet> {
    type Lines = Vec<(NaiveDate, Option<i64>, i64)>;
    let (from, to) = (range.from.unwrap_or(ever()), range.end(today));
    let spent = spending::by_month(db, from, to).await?;
    let earned = sources::by_month(db, from, to).await?;
    let mut s = Sheet::new("By Month", &[("Category", 26), ("Type", 11)]);
    s.frozen = 2;
    let Some(first) = spent.iter().chain(&earned).map(|l| l.0).min() else { return Ok(s) };
    let mut months = vec![first];
    while months[months.len() - 1] < month_start(to) {
        months.push(add_months(months[months.len() - 1], 1));
    }
    // A month only partly in the dates, or just begun, would pull the average down.
    let mut whole: Vec<NaiveDate> = months.iter().copied().filter(|m| *m >= from && month_end(*m) <= to).collect();
    let average = match whole.len() {
        0 => "Monthly average".to_string(),
        1 => "Average of 1 whole month".to_string(),
        n => format!("Average of {n} whole months"),
    };
    if whole.is_empty() {
        whole.clone_from(&months);
    }
    s.columns.extend(months.iter().map(|m| (month_label(*m, from, range.past(today)), 12.0)));
    s.columns.extend([("Total".to_string(), 14.0), (average, 16.0)]);
    let names: HashMap<i64, String> = Category::all(db).await?.into_iter().map(|c| (c.id, c.name)).collect();
    let figures = |by: &HashMap<NaiveDate, i64>| -> Vec<Cell> {
        let of = |list: &[NaiveDate]| list.iter().map(|m| by.get(m).copied().unwrap_or(0)).sum::<i64>();
        months.iter().map(|m| Cents(by.get(m).copied().unwrap_or(0))).chain([Cents(of(&months)), Cents((of(&whole) as f64 / whole.len() as f64).round() as i64)]).collect()
    };
    let mut block = |lines: &Lines, kind: &str, all: &str| {
        let mut by: HashMap<Option<i64>, HashMap<NaiveDate, i64>> = HashMap::new();
        let mut sums: HashMap<NaiveDate, i64> = HashMap::new();
        for (m, c, v) in lines {
            *by.entry(*c).or_default().entry(*m).or_default() += v;
            *sums.entry(*m).or_default() += v;
        }
        let mut list: Vec<(String, HashMap<NaiveDate, i64>)> =
            by.into_iter().map(|(c, v)| (c.and_then(|c| names.get(&c).cloned()).unwrap_or_else(|| "Uncategorized".into()), v)).collect();
        list.sort_by_key(|(n, v)| (-v.values().sum::<i64>(), n.clone()));
        for (n, v) in list {
            s.rows.push([text(n), text(kind)].into_iter().chain(figures(&v)).collect());
        }
        s.total([text(all), Blank].into_iter().chain(figures(&sums)).collect());
        sums
    };
    let out = block(&spent, "Spending", "Total spent");
    let mut left = block(&earned, "Income", "Total income");
    for (m, v) in out {
        *left.entry(m).or_default() -= v;
    }
    s.total([text("Left over"), Blank].into_iter().chain(figures(&left)).collect());
    Ok(s)
}

/// "Nov 2026", or "Nov 1–15, 2026" when only part of it was asked for.
fn month_label(month: NaiveDate, from: NaiveDate, to: Option<NaiveDate>) -> String {
    let (a, b) = (month.max(from), to.map_or(month_end(month), |t| t.min(month_end(month))));
    if a == month && b == month_end(month) {
        month.format("%b %Y").to_string()
    } else if a == b {
        a.format("%b %-d, %Y").to_string()
    } else {
        format!("{}–{}", a.format("%b %-d"), b.format("%-d, %Y"))
    }
}

/// Each account's balance on the last day asked for (or the last one on record before it), debts below zero, so they add up.
pub async fn accounts(db: &mut PgConnection, range: Range, today: NaiveDate) -> sqlx::Result<Sheet> {
    let to = range.end(today);
    let mut s = Sheet::new("Accounts", &[("Account", 28), ("Institution", 20), ("Type", 14), ("Balance", 15), ("As of", 12), ("Interest rate", 13), ("Closed on", 12)]);
    let list = shown_accounts(db).await?;
    let series = report::value_series(db, &list.iter().map(|a| a.id).collect::<Vec<_>>()).await?;
    let mut sum = 0;
    for a in &list {
        let last = series[&a.id].iter().rev().find(|(d, _)| *d <= to).copied();
        if last.is_none() && to < today {
            continue;
        }
        let closed = a.closed_on.filter(|c| *c <= to);
        let balance = if closed.is_some() { Some(0) } else { last.map(|l| l.1) };
        sum += balance.unwrap_or(0);
        let rate = if matches!(a.account_type.as_str(), "savings" | "hysa" | "checking" | "loan") && closed.is_none() { apy::for_id(db, a.id, &a.name(), today).await? } else { None };
        s.rows.push(vec![
            text(a.name()), text(&a.institution), text(a.type_label()), cents(balance), closed.or(last.map(|l| l.0)).map_or(Blank, Date), rate.map_or(Blank, |r| Percent(r.percent / 100.0)), closed.map_or(Blank, Date),
        ]);
    }
    if !s.rows.is_empty() {
        s.total(vec![text("Net worth"), Blank, Blank, Cents(sum), Blank, Blank, Blank]);
    }
    Ok(s)
}

/// Every account at the end of each month, side by side.
pub async fn balances(db: &mut PgConnection, range: Range, today: NaiveDate) -> sqlx::Result<Sheet> {
    let to = range.end(today);
    let mut s = Sheet::new("Balances", &[("Date", 12), ("Total", 15), ("Assets", 15), ("Debts", 15)]);
    s.frozen = 1;
    let mut list = shown_accounts(db).await?;
    let series = report::value_series(db, &list.iter().map(|a| a.id).collect::<Vec<_>>()).await?;
    list.retain(|a| series[&a.id].first().is_some_and(|(d, _)| *d <= to));
    let Some(first) = list.iter().map(|a| series[&a.id][0].0).min() else { return Ok(s) };
    let names: Vec<String> = list.iter().map(Account::name).collect();
    for (a, n) in list.iter().zip(&names) {
        // Two called "Checking" are told apart by their bank.
        let twice = names.iter().filter(|x| *x == n).count() > 1;
        let label = if twice && !a.institution.is_empty() { format!("{n} ({})", a.institution) } else { n.clone() };
        // And two at the same bank by a number.
        let free = (1..).map(|i| if i == 1 { label.clone() } else { format!("{label} {i}") }).find(|l| s.columns.iter().all(|c| c.0 != *l)).expect("a free name");
        s.columns.push((free, 18.0));
    }
    let mut month = month_start(first.max(range.from.unwrap_or(first)));
    while month <= to {
        let day = month_end(month).min(to);
        let (mut assets, mut debts) = (0, 0);
        let mut row = vec![];
        for a in &list {
            let v = performance::value_on(&series[&a.id], day).filter(|_| a.closed_on.is_none_or(|c| day < c));
            *(if LIABILITIES.contains(&a.account_type.as_str()) { &mut debts } else { &mut assets }) += v.unwrap_or(0);
            row.push(cents(v));
        }
        s.rows.push([Date(day), Cents(assets + debts), Cents(assets), Cents(debts)].into_iter().chain(row).collect());
        month = add_months(month, 1);
    }
    Ok(s)
}

/// Every balance on record, debts below zero. An account with none in those days gives its last one before them.
pub async fn daily_balances(db: &mut PgConnection, range: Range) -> sqlx::Result<Sheet> {
    let mut s = Sheet::new("Daily balances", &[("Date", 12), ("Account", 24), ("Institution", 18), ("Type", 14), ("Balance", 14), ("Available", 14), ("Source", 11), ("Account id", 38)]);
    let list: HashMap<Uuid, Account> = shown_accounts(db).await?.into_iter().map(|a| (a.id, a)).collect();
    let rows: Vec<(Uuid, NaiveDate, i64, Option<i64>, String)> = sqlx::query_as(
        "SELECT b.account_id, b.as_of_date, b.balance_cents, b.available_cents, b.source FROM balance_snapshots b JOIN accounts a ON a.id = b.account_id
         WHERE b.account_id = ANY($1) AND ($3::date IS NULL OR b.as_of_date <= $3)
           AND ($2::date IS NULL OR b.as_of_date >= $2
             OR b.as_of_date = (SELECT max(x.as_of_date) FROM balance_snapshots x WHERE x.account_id = b.account_id AND ($3::date IS NULL OR x.as_of_date <= $3)))
         ORDER BY b.as_of_date, a.display_order, a.created_at",
    )
    .bind(list.keys().copied().collect::<Vec<_>>())
    .bind(range.from)
    .bind(range.to)
    .fetch_all(db)
    .await?;
    for (id, day, balance, available, source) in rows {
        let a = &list[&id];
        s.rows.push(vec![Date(day), text(a.name()), text(&a.institution), text(a.type_label()), Cents(balance), cents(available), text(source_label(&source)), text(id.to_string())]);
    }
    Ok(s)
}

/// What each account held on the last day asked for, with what it cost as Investments shows it.
pub async fn holdings(db: &mut PgConnection, range: Range, today: NaiveDate) -> sqlx::Result<Sheet> {
    let (to, past) = (range.end(today), range.past(today));
    let mut s = Sheet::new(
        "Holdings",
        &[("As of", 12), ("Account", 24), ("Institution", 18), ("Account type", 13), ("Symbol", 10), ("Name", 34), ("Type", 13), ("Shares", 13), ("Price", 13), ("Value", 14), ("Average cost", 14), ("Cost basis", 14), ("Cost from", 22),
          ("Unrealized gain", 16), ("Gain %", 10), ("% of holdings", 14)],
    );
    let list: Vec<Account> = shown_accounts(db).await?.into_iter().filter(|a| a.investment() && a.closed_on.is_none_or(|c| c > to)).collect();
    let series = report::value_series(db, &list.iter().map(|a| a.id).collect::<Vec<_>>()).await?;
    let mut found = vec![];
    for a in &list {
        let held = report::holdings_on(db, &[a.id], to, past).await?;
        // Its bank sends only a total (many HSAs): one row, so the tab still adds up to what you have.
        let whole = if held.is_empty() { series[&a.id].iter().rev().find(|(d, c)| *d <= to && *c != 0).copied().filter(|l| series[&a.id].iter().rev().find(|(d, _)| *d <= to) == Some(l)) } else { None };
        found.push((a, held, whole));
    }
    let all: i64 = found.iter().map(|(_, held, whole)| held.iter().map(|h| h.value_cents).sum::<i64>() + whole.map_or(0, |w| w.1)).sum();
    // As Investments has it: of what's itemized.
    let itemized: i64 = found.iter().flat_map(|(_, held, _)| held).map(|h| h.value_cents).sum();
    let share = |v: i64| if itemized > 0 { Percent(v as f64 / itemized as f64) } else { Blank };
    let (mut gains, mut costs) = (None, 0);
    for (a, held, whole) in found {
        let who = || [text(a.name()), text(&a.institution), text(a.type_label())];
        for h in held {
            let gain = h.gain_cents().filter(|_| h.security_type != "cash");
            gains = gain.map(|g| gains.unwrap_or(0) + g).or(gains);
            costs += gain.and(h.cost_basis_cents).unwrap_or(0);
            let rate = gain.zip(h.cost_basis_cents).filter(|(_, c)| *c > 0).map(|(g, c)| g as f64 / c as f64);
            let from = match (h.cost_from, h.cost_basis_cents) {
                (Some("yours"), _) => "You",
                (Some("deposits"), _) => "Purchases and deposits",
                (Some(_), _) => "Purchases",
                (None, Some(_)) => "Institution",
                (None, None) => "",
            };
            // A dollar is no share, and has no price.
            let shares = h.quantity.parse::<f64>().ok().filter(|_| h.security_type != "cash");
            let each = shares.zip(h.cost_basis_cents).filter(|(n, _)| *n > 0.0).map(|(n, c)| (c as f64 / n).round() as i64);
            let price = h.price_cents.filter(|_| shares.is_some());
            s.rows.push([Date(h.as_of_date)].into_iter().chain(who()).chain([
                text(h.symbol.unwrap_or_default()), text(h.name), text(models::security_label(&h.security_type)), shares.map_or(Blank, Number), cents(price), Cents(h.value_cents),
                cents(each), cents(h.cost_basis_cents), text(from), cents(gain), rate.map_or(Blank, Percent), share(h.value_cents),
            ]).collect());
        }
        if let Some((day, v)) = whole {
            s.rows.push([Date(day)].into_iter().chain(who()).chain([Blank, text("Not itemized"), Blank, Blank, Blank, Cents(v), Blank, Blank, Blank, Blank, Blank, Blank]).collect());
        }
    }
    if !s.rows.is_empty() {
        // No total for the cost: one that isn't known would make it look lower than it is.
        let mut row = vec![Blank; s.columns.len()];
        (row[1], row[9], row[13]) = (text("Total"), Cents(all), cents(gains));
        row[14] = gains.filter(|_| costs > 0).map_or(Blank, |g| Percent(g as f64 / costs as f64));
        s.total(row);
    }
    Ok(s)
}

/// Every position on every day there is one on record, as its source sent it.
pub async fn daily_holdings(db: &mut PgConnection, range: Range) -> sqlx::Result<Sheet> {
    type Row = (NaiveDate, Uuid, Option<String>, String, String, rust_decimal::Decimal, Option<i64>, i64, Option<i64>);
    let mut s = Sheet::new("Daily holdings", &[("Date", 12), ("Account", 24), ("Institution", 18), ("Symbol", 10), ("Name", 34), ("Type", 13), ("Shares", 13), ("Price", 13), ("Value", 14), ("Institution's cost basis", 22), ("Account id", 38)]);
    let list: HashMap<Uuid, Account> = shown_accounts(db).await?.into_iter().map(|a| (a.id, a)).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT h.as_of_date, h.account_id, s.symbol, s.name, s.security_type, h.quantity, h.price_cents, h.market_value_cents, h.cost_basis_cents
         FROM holding_snapshots h JOIN accounts a ON a.id = h.account_id JOIN securities s ON s.id = h.security_id
         WHERE h.account_id = ANY($1) AND ($2::date IS NULL OR h.as_of_date >= $2) AND ($3::date IS NULL OR h.as_of_date <= $3)
         ORDER BY h.as_of_date, a.display_order, a.created_at, s.symbol NULLS LAST, s.name",
    )
    .bind(list.keys().copied().collect::<Vec<_>>())
    .bind(range.from)
    .bind(range.to)
    .fetch_all(db)
    .await?;
    for r in rows {
        let a = &list[&r.1];
        s.rows.push(vec![
            Date(r.0), text(a.name()), text(&a.institution), text(names::ticker(r.2.clone()).unwrap_or_default()), text(names::display(r.2.as_deref(), &r.3, &r.4)), text(models::security_label(&r.4)),
            crate::providers::quantities::format(&r.5).parse().map_or(Blank, Number), cents(r.6), Cents(r.7), cents(r.8), text(r.1.to_string()),
        ]);
    }
    Ok(s)
}

static SHARES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:buy|sell|transfer of|deposit of|withdrawal of) ([0-9][0-9,]*(?:\.[0-9]+)?|\.[0-9]+) ").expect("valid"));
static EACH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bfor \$([0-9][0-9,]*(?:\.[0-9]+)?) each\b").expect("valid"));

/// The shares and the price of each, when the bank's words have them.
fn shares_in(description: &str) -> (Option<f64>, Option<f64>) {
    let find = |r: &Regex| r.captures(description).and_then(|c| c[1].replace(',', "").parse::<f64>().ok()).filter(|n| *n > 0.0);
    (find(&SHARES), find(&EACH))
}

/// Buys, sells, dividends and the rest, by what they were for.
pub async fn investment_activity(db: &mut PgConnection, rows: &[TxnRow]) -> sqlx::Result<Sheet> {
    let mut s = Sheet::new(
        "Investment Activity",
        &[("Date", 12), ("Account", 24), ("Institution", 18), ("Symbol", 10), ("Name", 34), ("Action", 14), ("Shares", 13), ("Price", 13), ("Amount", 14), ("Bank description", 50)],
    );
    let rows: Vec<(&TxnRow, String, &str)> = rows
        .iter()
        .filter(|r| INVESTMENT_TYPES.contains(&r.account_type.as_str()) && !r.pending)
        .filter_map(|r| activity::parts(&r.description_raw, &r.payee_normalized, &r.kind, r.amount_cents, r.repaid).map(|(n, what)| (r, n, what)))
        .collect();
    let sent: HashMap<Uuid, (Option<f64>, Option<f64>)> = sqlx::query_as::<_, (Uuid, serde_json::Value)>("SELECT id, raw FROM transactions WHERE id = ANY($1) AND raw ? 'investment_transaction_id'")
        .bind(rows.iter().map(|r| r.0.id).collect::<Vec<_>>())
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|(id, raw)| {
            let n = |k: &str| raw[k].as_f64().map(f64::abs).filter(|v| *v > 0.0);
            (id, (n("quantity"), n("price")))
        })
        .collect();
    let known: Vec<(Option<String>, String, String)> = sqlx::query_as("SELECT symbol, name, security_type FROM securities ORDER BY id").fetch_all(&mut *db).await?;
    let known: Vec<(String, String)> = known.into_iter().filter_map(|(s, n, t)| Some((names::ticker(s.clone())?, names::display(s.as_deref(), &n, &t)))).collect();
    let accounts: HashMap<Uuid, String> = Account::all(db).await?.into_iter().map(|a| (a.id, a.name())).collect();
    for (r, named, what) in rows {
        // Either the ticker or the name; what you hold or held often tells the other.
        let match_ = known.iter().find(|(s, n)| s.eq_ignore_ascii_case(&named) || n.eq_ignore_ascii_case(&named));
        let (symbol, name) = match match_ {
            Some((s, n)) => (s.clone(), n.clone()),
            None if named.len() <= 6 && named.chars().all(|c| c.is_ascii_uppercase() || c == '.') => (named, String::new()),
            None => (String::new(), named),
        };
        let (shares, price) = sent.get(&r.id).copied().unwrap_or_default();
        let worded = shares_in(&r.description_raw);
        s.rows.push(vec![
            Date(r.posted_date), text(accounts.get(&r.account_id).unwrap_or(&r.account_name)), text(&r.account_institution), text(symbol), text(name), text(what), shares.or(worded.0).map_or(Blank, Number),
            price.or(worded.1).map_or(Blank, |p| Cents((p * 100.0).round() as i64)), Cents(r.amount_cents), text(&r.description_raw),
        ]);
    }
    Ok(s)
}

/// What went into your 401(k)s, IRAs and HSAs for each tax year the days touch.
pub async fn contributions(db: &mut PgConnection, range: Range, today: NaiveDate) -> sqlx::Result<Sheet> {
    let mut s = Sheet::new("Contributions", &[("Tax year", 10), ("Plan", 10), ("Account", 28), ("Institution", 20), ("Type", 14), ("Your money", 14), ("Employer", 14), ("Complete", 44)]);
    let prefs = Prefs::load(db).await?;
    let (first, last) = (range.from.map_or(i32::MIN, |d| d.year()), range.end(today).year());
    for (family, plan) in [(Family::K401, "401(k)"), (Family::Ira, "IRA"), (Family::Hsa, "HSA")] {
        for year in contrib::years(db, family, today).await?.into_iter().filter(|y| (first..=last).contains(y)) {
            let found = contrib::year(db, family, year, today, contrib::built_in(), &prefs).await?;
            // Deposits nobody has said are contributions or not: leaving them out quietly would make the room left look bigger.
            let mut asked: Vec<(Uuid, String, i64)> = vec![];
            for d in &found.ask {
                match asked.iter_mut().find(|a| a.0 == d.account_id) {
                    Some(a) => a.2 += d.cents,
                    None => asked.push((d.account_id, d.account.clone(), d.cents)),
                }
            }
            let waiting = |c: i64| text(format!("No, {} more may be a contribution", money::format(c)));
            for l in found.lines {
                let more = l.account_id.and_then(|id| asked.iter().position(|a| a.0 == id)).map(|i| asked.remove(i).2);
                if l.cents == 0 && l.employer_cents == 0 && l.typed.is_none() && more.is_none() {
                    continue;
                }
                let kind = match l.kind.as_str() {
                    "roth" => "Roth",
                    "traditional" => "Traditional",
                    "k401" => "401(k)",
                    _ => "HSA",
                };
                // Not all of it is known, or some of it may be your employer's.
                let sure = match (l.complete, l.whose) {
                    _ if more.is_some() => waiting(more.unwrap_or(0)),
                    (true, false) => text("Yes"),
                    (false, _) => text("No, at least this much"),
                    (true, true) => text("May include employer"),
                };
                s.rows.push(vec![Number(f64::from(year)), text(plan), text(l.name), text(l.institution), text(kind), Cents(l.cents), Cents(l.employer_cents), sure]);
            }
            for (_, name, c) in asked {
                s.rows.push(vec![Number(f64::from(year)), text(plan), text(name), Blank, Blank, Cents(0), Cents(0), waiting(c)]);
            }
            if let Some(sent) = found.sent {
                s.rows.push(vec![Number(f64::from(year)), text(plan), text("Not linked"), Blank, Blank, Cents(0), Cents(0), text(format!("No, {} was sent there from {}", money::format(sent.cents), sent.from))]);
            }
        }
    }
    Ok(s)
}

/// Bills and income that repeat, as they are now.
pub async fn recurring_items(db: &mut PgConnection, today: NaiveDate, tz: chrono_tz::Tz) -> sqlx::Result<Sheet> {
    let mut s = Sheet::new("Recurring", &[("Name", 30), ("Amount", 13), ("Repeats", 16), ("Next date", 12), ("Per year", 14), ("Category", 22), ("Status", 10)]);
    recurring::refresh_amounts(db, today, tz).await?;
    let items = recurring::items(db).await?;
    let seen = recurring::last_seen(db, &items).await?;
    let names: HashMap<i64, String> = Category::all(db).await?.into_iter().map(|c| (c.id, c.name)).collect();
    let mut list: Vec<(NaiveDate, &recurring::Item)> =
        items.iter().filter(|i| !i.hidden).map(|i| (recurring::next_due(&i.cadence, i.next_date, today, seen.get(&i.id).copied()), i)).collect();
    list.sort_by_key(|(next, i)| (!i.active, *next, i.id));
    for (next, i) in list {
        let repeats = recurring::CADENCES.iter().find(|(k, _)| *k == i.cadence).map_or(i.cadence.as_str(), |(_, l)| l);
        s.rows.push(vec![
            text(&i.name), Cents(i.amount_cents), text(repeats), if i.active { Date(next) } else { Blank }, Cents(recurring::yearly_cents(&i.cadence, i.amount_cents)),
            text(i.category_id.and_then(|c| names.get(&c).cloned()).unwrap_or_else(|| "Uncategorized".into())), text(if i.active { "Active" } else { "Paused" }),
        ]);
    }
    Ok(s)
}

/// Every tab with something in it. Empty when nothing is from those days or before them.
pub async fn everything(db: &mut PgConnection, range: Range, today: NaiveDate, tz: chrono_tz::Tz) -> sqlx::Result<Vec<Sheet>> {
    let (list, rows) = transactions(db, &Search { from: range.from, to: range.to, page: 1, ..Default::default() }).await?;
    if rows.is_empty() && range.from.is_some_and(|f| f > today) {
        return Ok(vec![]);
    }
    let mut all = vec![list, by_month(db, range, today).await?, accounts(db, range, today).await?, balances(db, range, today).await?, holdings(db, range, today).await?,
        investment_activity(db, &rows).await?, contributions(db, range, today).await?];
    all.retain(|s| !s.rows.is_empty());
    if !all.is_empty() {
        // Without the tab it would look like something went wrong.
        if rows.is_empty() {
            let mut none = Sheet::new("Transactions", &[("Date", 12)]);
            none.rows.push(vec![text("No transactions in these dates")]);
            all.insert(0, none);
        }
        // Always as it is today, so on its own it isn't from the days asked for.
        all.extend(Some(recurring_items(db, today, tz).await?).filter(|s| !s.rows.is_empty()));
    }
    Ok(all)
}

// ---- Files --------------------------------------------------------------------------

/// Without what a spreadsheet can't hold: control characters, and more than fits in a cell.
fn clean(s: &str) -> String {
    let (mut out, mut units) = (String::new(), 0);
    for c in s.chars().filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}') || matches!(c, '\n' | '\t')) {
        units += c.len_utf16();
        if units > LONGEST {
            break;
        }
        out.push(c);
    }
    out
}

pub fn xlsx(sheets: &[Sheet]) -> Result<Vec<u8>, XlsxError> {
    let mut book = Workbook::new();
    for s in sheets {
        let tab = book.add_worksheet();
        tab.set_name(s.name)?;
        let style = |cell: &Cell, bold: bool| {
            let f = match cell {
                Cents(_) => Format::new().set_num_format("$#,##0.00;-$#,##0.00"),
                Percent(_) => Format::new().set_num_format("0.00%"),
                Date(_) => Format::new().set_num_format("yyyy-mm-dd").set_align(FormatAlign::Left),
                _ => Format::new(),
            };
            if bold { f.set_bold().set_border_top(FormatBorder::Thin) } else { f }
        };
        for (c, (name, width)) in s.columns.iter().enumerate() {
            let c = c as u16;
            // Room for the heading in bold, and the filter button beside it.
            tab.set_column_width(c, width.max(name.chars().count() as f64 * 1.15 + 4.0))?;
            // Over numbers, a heading lines up with them.
            let right = s.rows.iter().filter_map(|r| r.get(usize::from(c))).find(|x| **x != Blank).is_some_and(|x| matches!(x, Cents(_) | Number(_) | Percent(_)));
            let head = Format::new().set_bold();
            // The button sits at the right end, so those headings keep clear of it.
            tab.write_string_with_format(0, c, clean(name), &if right { head.set_align(FormatAlign::Right).set_indent(2) } else { head.set_align(FormatAlign::Left) })?;
        }
        for (r, row) in s.rows.iter().enumerate() {
            let bold = s.totals.contains(&r);
            for (c, cell) in row.iter().enumerate() {
                let (r, c, f) = (r as u32 + 1, c as u16, style(cell, bold));
                match cell {
                    Blank if !bold => continue,
                    Blank => tab.write_blank(r, c, &f)?,
                    Cell::Text(t) => tab.write_string_with_format(r, c, clean(t), &f)?,
                    Cents(v) => tab.write_number_with_format(r, c, *v as f64 / 100.0, &f)?,
                    Number(v) | Percent(v) => tab.write_number_with_format(r, c, *v, &f)?,
                    Date(d) => tab.write_datetime_with_format(r, c, d, &f)?,
                };
            }
        }
        tab.set_freeze_panes(1, s.frozen)?;
        // Sorting or filtering must not move a total: only the rows above the first one.
        let listed = s.totals.first().copied().unwrap_or(s.rows.len());
        if listed > 0 && s.totals.len() < 2 {
            tab.autofilter(0, 0, listed as u32, s.columns.len() as u16 - 1)?;
        }
    }
    book.save_to_buffer()
}

pub fn csv(s: &Sheet) -> anyhow::Result<Vec<u8>> {
    // The mark at the start is how Excel knows it's UTF-8; without it "é" comes out as "Ã©".
    let mut w = csv::Writer::from_writer("\u{feff}".as_bytes().to_vec());
    w.write_record(s.columns.iter().map(|c| &c.0))?;
    for (_, row) in s.rows.iter().enumerate().filter(|(i, _)| !s.totals.contains(i)) {
        w.write_record(row.iter().map(|c| match c {
            Blank => String::new(),
            Cell::Text(t) => text_cell(t.clone()),
            Cents(v) => money::to_decimal(*v),
            Number(v) => v.to_string(),
            Percent(v) => format!("{:.2}%", v * 100.0),
            Date(d) => d.to_string(),
        }))?;
    }
    w.into_inner().map_err(|e| anyhow::anyhow!(e.to_string()))
}

/// Text from banks (merchant names, notes) could start with = + - @ and run as a
/// formula when the export is opened in Excel or Sheets; a leading ' keeps it text.
fn text_cell(s: String) -> String {
    let s = clean(&s);
    if s.starts_with('\t') || s.trim_start().starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s }
}

/// The days a choice on the page stands for.
pub fn preset(name: &str, today: NaiveDate) -> Option<Range> {
    let month = month_start(today);
    let year = |y: i32| NaiveDate::from_ymd_opt(y, 1, 1).zip(NaiveDate::from_ymd_opt(y, 12, 31));
    let (from, to) = match name {
        "all" => return Some(Range::default()),
        "this_month" => (month, today),
        "last_month" => (add_months(month, -1), month - Days::new(1)),
        "this_year" => (year(today.year())?.0, today),
        "last_year" => year(today.year() - 1)?,
        _ => return None,
    };
    Some(Range { from: Some(from), to: Some(to) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn neutralizes_spreadsheet_formulas() {
        assert_eq!(text_cell("=HYPERLINK(\"x\")".into()), "'=HYPERLINK(\"x\")");
        assert_eq!(text_cell("@SUM(A1)".into()), "'@SUM(A1)");
        assert_eq!(text_cell("Trader Joe's".into()), "Trader Joe's");
        assert_eq!(text_cell("\n =1+1".into()), "'\n =1+1");
    }

    #[test]
    fn part_of_a_month_says_which_part() {
        let label = |from: &str, to: Option<&str>| month_label(d("2026-11-01"), d(from), to.map(d));
        assert_eq!(label("2026-01-01", None), "Nov 2026");
        assert_eq!(label("2026-11-01", Some("2026-11-30")), "Nov 2026");
        assert_eq!(label("2026-10-10", Some("2026-11-15")), "Nov 1–15, 2026");
        assert_eq!(label("2026-11-10", None), "Nov 10–30, 2026");
        assert_eq!(label("2026-11-15", Some("2026-11-15")), "Nov 15, 2026");
    }

    #[test]
    fn a_part_of_a_split_is_what_its_category_is() {
        for (whole, category, amount, want) in [
            ("income", Some("expense"), -500, "expense"), ("income", Some("expense"), 500, "refund"), ("income", Some("income"), 500, "income"), ("expense", Some("expense"), -500, "expense"),
            ("expense", Some("transfer"), -500, "transfer"), ("expense", None, -500, "expense"), ("fee", Some("expense"), -5, "fee"),
        ] {
            assert_eq!(part_kind(whole, category, amount), want, "{whole} {category:?} {amount}");
        }
    }

    #[test]
    fn choices_stand_for_whole_days() {
        let r = |n| preset(n, d("2027-01-15")).map(|r| (r.from.map(|d| d.to_string()), r.to.map(|d| d.to_string())));
        let days = |a: &str, b: &str| Some((Some(a.to_string()), Some(b.to_string())));
        assert_eq!(r("all"), Some((None, None)));
        assert_eq!(r("this_month"), days("2027-01-01", "2027-01-15"));
        assert_eq!(r("last_month"), days("2026-12-01", "2026-12-31"));
        assert_eq!(r("this_year"), days("2027-01-01", "2027-01-15"));
        assert_eq!(r("last_year"), days("2026-01-01", "2026-12-31"));
        assert_eq!(r("custom"), None);
    }

    #[test]
    fn shares_and_price_are_read_from_the_words() {
        assert_eq!(shares_in("buy 0.500000 shares of VTI for $1,300.25 each - PURCHASED"), (Some(0.5), Some(1300.25)));
        assert_eq!(shares_in("Deposit of 0.025000 ETH totaling $41.25. - DEPOSIT"), (Some(0.025), None));
        assert_eq!(shares_in("YOU BOUGHT NVIDIA CORPORATION COM (NVDA) (Cash)"), (None, None));
    }

    #[test]
    fn files_hold_any_text() {
        assert_eq!(clean("a\u{0}b\u{b}c\nd🍜"), "abc\nd🍜");
        assert_eq!(clean(&"🍜".repeat(20_000)).encode_utf16().count(), LONGEST - 1);
        let mut s = Sheet::new("Test", &[("Name", 10), ("Amount", 10)]);
        s.rows = vec![vec![text("=1+1 \u{1}é"), Cents(-1_234)], vec![Blank, Cents(i64::from(i32::MAX))]];
        s.total(vec![text("Total"), Cents(5)]);
        let file = xlsx(&[s]).unwrap();
        assert!(file.starts_with(b"PK"));
        let mut s = Sheet::new("Test", &[("Name", 10), ("Amount", 10)]);
        s.rows = vec![vec![text("=1+1 é"), Cents(-1_234)]];
        s.total(vec![text("Total"), Cents(5)]);
        assert_eq!(String::from_utf8(csv(&s).unwrap()).unwrap(), "\u{feff}Name,Amount\n'=1+1 é,-12.34\n");
    }
}
