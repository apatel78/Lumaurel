//! Recurring bills and deposits: the ones you've confirmed (the `recurring`
//! table) and the ones the transaction history suggests.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate};
use serde::Serialize;
use sqlx::PgConnection;

use crate::categorize::payees;
use crate::util::{add_months, month_end, month_start};

pub const CADENCES: [(&str, &str); 6] = [
    ("weekly", "Every week"),
    ("biweekly", "Every 2 weeks"),
    ("semimonthly", "Twice a month"),
    ("monthly", "Every month"),
    ("quarterly", "Every 3 months"),
    ("yearly", "Every year"),
];

pub fn valid_cadence(c: &str) -> bool {
    CADENCES.iter().any(|(k, _)| *k == c)
}

fn add_months_keep_day(d: NaiveDate, n: i32) -> NaiveDate {
    let m = add_months(month_start(d), n);
    m.with_day(d.day().min(month_end(m).day())).unwrap_or(m)
}

/// The date after `d` for this cadence. Twice-a-month pairs a day with the one
/// 14 days later (the 1st and 15th, the 5th and 19th).
pub fn step(cadence: &str, d: NaiveDate) -> NaiveDate {
    match cadence {
        "weekly" => d + Duration::days(7),
        "biweekly" => d + Duration::days(14),
        "semimonthly" => {
            if d.day() < 15 {
                d.with_day((d.day() + 14).min(month_end(d).day())).unwrap_or(d + Duration::days(14))
            } else {
                let first = (d.day() - 14).clamp(1, 14);
                let m = add_months(month_start(d), 1);
                m.with_day(first).unwrap_or(m)
            }
        }
        "quarterly" => add_months_keep_day(d, 3),
        "yearly" => add_months_keep_day(d, 12),
        _ => add_months_keep_day(d, 1),
    }
}

/// The `i`th date counting from `anchor`. Month-based cadences are counted from the
/// anchor itself, so a bill on the 31st goes back to the 31st after a short month.
fn occurrence(cadence: &str, anchor: NaiveDate, previous: NaiveDate, i: i32) -> NaiveDate {
    match cadence {
        "monthly" => add_months_keep_day(anchor, i),
        "quarterly" => add_months_keep_day(anchor, 3 * i),
        "yearly" => add_months_keep_day(anchor, 12 * i),
        _ => step(cadence, previous),
    }
}

/// Every date from `anchor` on.
fn dates<'a>(cadence: &'a str, anchor: NaiveDate) -> impl Iterator<Item = NaiveDate> + 'a {
    let mut previous = anchor;
    (0..2000).map(move |i| {
        if i > 0 {
            previous = occurrence(cadence, anchor, previous, i);
        }
        previous
    })
}

/// The first date on or after `today`, walking forward from `next`.
pub fn next_on_or_after(cadence: &str, next: NaiveDate, today: NaiveDate) -> NaiveDate {
    dates(cadence, next).find(|d| *d >= today).unwrap_or(next)
}

/// Dates in [today, horizon].
pub fn project(cadence: &str, next: NaiveDate, today: NaiveDate, horizon: NaiveDate) -> Vec<NaiveDate> {
    dates(cadence, next).skip_while(|d| *d < today).take_while(|d| *d <= horizon).take(40).collect()
}

/// Guesses the cadence from the day gaps between occurrences.
pub fn cadence_of(gaps: &[i64]) -> Option<&'static str> {
    if gaps.is_empty() {
        return None;
    }
    let mut sorted = gaps.to_vec();
    sorted.sort();
    let median = sorted[sorted.len() / 2];
    if gaps.iter().any(|g| (g - median).abs() > 6) {
        return None;
    }
    match median {
        6..=8 => Some("weekly"),
        13..=17 if gaps.iter().any(|g| *g != median) => Some("semimonthly"),
        12..=16 => Some("biweekly"),
        26..=35 => Some("monthly"),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Detected {
    pub payee: String,
    pub name: String,
    pub amount_cents: i64,
    pub cadence: &'static str,
    pub next_date: NaiveDate,
    pub last_date: NaiveDate,
    pub count: usize,
    pub category_id: Option<i64>,
}

/// Payees seen at least 3 times in the last ~4 months at even spacing.
pub async fn detect(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<Vec<Detected>> {
    let rows: Vec<(String, NaiveDate, i64, Option<i64>, String, Option<String>)> = sqlx::query_as(
        "SELECT t.payee_normalized, t.posted_date, t.amount_cents, t.category_id, t.description_raw, al.display_name
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized
         WHERE NOT a.hidden AND NOT t.pending AND t.posted_date >= $1 AND t.payee_normalized <> ''
           AND t.kind IN ('expense', 'income', 'interest')
         ORDER BY t.payee_normalized, t.posted_date",
    )
    .bind(today - Duration::days(125))
    .fetch_all(&mut *conn)
    .await?;
    let mut by_payee: HashMap<String, Vec<(NaiveDate, i64, Option<i64>, String, Option<String>)>> = HashMap::new();
    for (p, d, c, cat, desc, alias) in rows {
        by_payee.entry(p).or_default().push((d, c, cat, desc, alias));
    }
    let mut out = vec![];
    for (payee, list) in by_payee {
        if list.len() < 3 {
            continue;
        }
        let gaps: Vec<i64> = list.windows(2).map(|w| (w[1].0 - w[0].0).num_days()).collect();
        let Some(cadence) = cadence_of(&gaps) else { continue };
        let mut amounts: Vec<i64> = list.iter().map(|x| x.1).collect();
        amounts.sort();
        let last = list.last().unwrap();
        let name = last.4.clone().unwrap_or_else(|| {
            let n = payees::display(&payee);
            if n.is_empty() { last.3.clone() } else { n }
        });
        out.push(Detected {
            name,
            amount_cents: amounts[amounts.len() / 2],
            cadence,
            next_date: next_on_or_after(cadence, step(cadence, last.0), today),
            last_date: last.0,
            count: list.len(),
            category_id: last.2,
            payee,
        });
    }
    out.sort_by(|a, b| a.next_date.cmp(&b.next_date).then(a.name.cmp(&b.name)));
    Ok(out)
}

#[derive(Clone, Debug, sqlx::FromRow, Serialize)]
pub struct Item {
    pub id: i64,
    pub name: String,
    pub payee_normalized: String,
    pub amount_cents: i64,
    pub cadence: String,
    pub next_date: NaiveDate,
    pub category_id: Option<i64>,
    pub active: bool,
    /// Dismissed or deleted: out of sight, and not suggested again.
    pub hidden: bool,
}

pub async fn items(conn: &mut PgConnection) -> sqlx::Result<Vec<Item>> {
    sqlx::query_as("SELECT id, name, payee_normalized, amount_cents, cadence, next_date, category_id, active, hidden FROM recurring ORDER BY active DESC, name")
        .fetch_all(conn)
        .await
}

/// Typical days between occurrences.
fn period_days(cadence: &str) -> i64 {
    match cadence {
        "weekly" => 7,
        "biweekly" => 14,
        "semimonthly" => 15,
        "quarterly" => 91,
        "yearly" => 365,
        _ => 30,
    }
}

/// The next date that hasn't been paid yet.
pub fn next_due(cadence: &str, next: NaiveDate, today: NaiveDate, last_seen: Option<NaiveDate>) -> NaiveDate {
    dates(cadence, next).skip_while(|d| *d < today).take(50).find(|d| !already_paid(cadence, *d, last_seen)).unwrap_or(next)
}

/// The dates in `today..=horizon` this item is still due, leaving out one that already posted.
pub fn due_between(cadence: &str, next: NaiveDate, today: NaiveDate, horizon: NaiveDate, last_seen: Option<NaiveDate>) -> Vec<NaiveDate> {
    project(cadence, next, today, horizon).into_iter().filter(|d| !already_paid(cadence, *d, last_seen)).collect()
}

/// What it comes to over a year: a yearly bill once, a monthly one twelve times.
pub fn yearly_cents(cadence: &str, cents: i64) -> i64 {
    cents
        * match cadence {
            "weekly" => 52,
            "biweekly" => 26,
            "semimonthly" => 24,
            "quarterly" => 4,
            "yearly" => 1,
            _ => 12,
        }
}

/// A charge that already posted near this date (banks post a few days early
/// or late) means this one is paid, not upcoming.
fn already_paid(cadence: &str, due: NaiveDate, last_seen: Option<NaiveDate>) -> bool {
    last_seen.is_some_and(|l| (due - l).num_days() < period_days(cadence) / 2)
}

#[derive(Debug, Serialize)]
pub struct Upcoming {
    pub name: String,
    pub date: NaiveDate,
    pub amount_cents: i64,
    pub category_id: Option<i64>,
    /// false: a guess from history you haven't confirmed yet.
    pub confirmed: bool,
}

/// What's due in the next 30 days: everything you've confirmed, plus guesses
/// for payees you haven't confirmed or dismissed.
pub async fn upcoming(conn: &mut PgConnection, today: NaiveDate) -> sqlx::Result<Vec<Upcoming>> {
    let horizon = today + Duration::days(30);
    let mine = items(&mut *conn).await?;
    let known: HashSet<&str> = mine.iter().map(|i| i.payee_normalized.as_str()).filter(|p| !p.is_empty()).collect();
    let payees: Vec<String> = mine.iter().map(|i| i.payee_normalized.clone()).filter(|p| !p.is_empty()).collect();
    let seen: HashMap<String, NaiveDate> =
        sqlx::query_as("SELECT payee_normalized, max(posted_date) FROM transactions WHERE payee_normalized = ANY($1) GROUP BY 1")
            .bind(&payees)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let mut out = vec![];
    for i in mine.iter().filter(|i| i.active) {
        let last = seen.get(&i.payee_normalized).copied();
        for date in due_between(&i.cadence, i.next_date, today, horizon, last) {
            out.push(Upcoming { name: i.name.clone(), date, amount_cents: i.amount_cents, category_id: i.category_id, confirmed: true });
        }
    }
    for d in detect(&mut *conn, today).await?.into_iter().filter(|d| !known.contains(d.payee.as_str())) {
        for date in project(d.cadence, d.next_date, today, horizon) {
            out.push(Upcoming { name: d.name.clone(), date, amount_cents: d.amount_cents, category_id: d.category_id, confirmed: false });
        }
    }
    out.sort_by(|a, b| a.date.cmp(&b.date).then(a.name.cmp(&b.name)));
    out.truncate(8);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn twice_a_month_alternates_between_the_two_days() {
        assert_eq!(step("semimonthly", d("2026-12-01")), d("2026-12-15"));
        assert_eq!(step("semimonthly", d("2026-12-15")), d("2027-01-01"));
        assert_eq!(step("semimonthly", d("2027-02-14")), d("2027-02-28"));
    }

    #[test]
    fn monthly_keeps_the_day_where_it_can() {
        assert_eq!(step("monthly", d("2026-01-31")), d("2026-02-28"));
        assert_eq!(step("monthly", d("2026-03-08")), d("2026-04-08"));
        assert_eq!(step("yearly", d("2026-03-08")), d("2027-03-08"));
    }

    #[test]
    fn cadence_comes_from_the_gaps() {
        assert_eq!(cadence_of(&[14, 16, 14, 17]), Some("semimonthly"));
        assert_eq!(cadence_of(&[14, 14, 14]), Some("biweekly"));
        assert_eq!(cadence_of(&[31, 30, 31]), Some("monthly"));
        assert_eq!(cadence_of(&[7, 7, 8]), Some("weekly"));
        assert_eq!(cadence_of(&[3, 40, 12]), None);
    }

    #[test]
    fn a_bill_that_already_posted_is_not_upcoming() {
        assert!(already_paid("semimonthly", d("2026-12-15"), Some(d("2026-12-15"))));
        assert!(already_paid("monthly", d("2027-01-01"), Some(d("2026-12-30"))), "posted two days early");
        assert!(!already_paid("monthly", d("2027-01-01"), Some(d("2026-12-01"))));
        assert!(!already_paid("monthly", d("2027-01-01"), None));
    }

    #[test]
    fn projection_starts_today_or_later() {
        let got = project("monthly", d("2026-10-08"), d("2026-12-15"), d("2027-01-14"));
        assert_eq!(got, vec![d("2027-01-08")]);
    }

    #[test]
    fn a_month_end_bill_stays_on_the_month_end() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(project("monthly", d(1, 31), d(1, 1), d(4, 30)), vec![d(1, 31), d(2, 28), d(3, 31), d(4, 30)]);
    }
}
