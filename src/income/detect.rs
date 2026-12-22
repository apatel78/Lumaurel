//! Finds regular payers among deposits. A payer is suggested when a payroll
//! word appears, or when it paid at least 3 times on a weekly, biweekly,
//! semimonthly or monthly rhythm (within about 3 days). Pure, unit tested.

use chrono::{Datelike, NaiveDate};

use crate::categorize::defaults;

pub const TOLERANCE: i64 = 3;

#[derive(Clone, Debug)]
pub struct Deposit {
    pub posted_date: NaiveDate,
    pub amount_cents: i64,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub cadence: &'static str,
    pub typical_amount_cents: i64,
    pub deposit_count: i64,
    pub last_seen: NaiveDate,
}

fn near(v: i64, target: i64, tol: i64) -> bool {
    (v - target).abs() <= tol
}

/// Days of the month fall into at most two clusters (e.g. the 1st and 15th).
fn two_month_days(dates: &[NaiveDate]) -> bool {
    let mut clusters: Vec<i64> = vec![];
    for d in dates {
        let day = d.day() as i64;
        // The 30th and the 1st are close (month-end paydays slide).
        let hit = clusters.iter().any(|c| (c - day).abs().min(31 - (c - day).abs()) <= TOLERANCE);
        if !hit {
            clusters.push(day);
        }
    }
    clusters.len() <= 2
}

/// The rhythm of at least 3 deposit dates (oldest first), or None.
pub fn detect_cadence(dates: &[NaiveDate]) -> Option<&'static str> {
    if dates.len() < 3 {
        return None;
    }
    let recent = &dates[dates.len().saturating_sub(8)..];
    let gaps: Vec<i64> = recent.windows(2).map(|w| (w[1] - w[0]).num_days()).collect();
    if gaps.iter().any(|&g| g <= 0) {
        return None;
    }
    let all = |f: &dyn Fn(i64) -> bool| gaps.iter().all(|&g| f(g));
    if all(&|g| near(g, 7, TOLERANCE)) {
        return Some("weekly");
    }
    if all(&|g| near(g, 14, 1)) {
        return Some("biweekly");
    }
    if all(&|g| (12..=19).contains(&g)) && two_month_days(recent) {
        return Some("semimonthly");
    }
    if all(&|g| near(g, 14, TOLERANCE)) {
        return Some("biweekly");
    }
    if all(&|g| (27..=34).contains(&g)) {
        return Some("monthly");
    }
    None
}

fn median(values: &mut [i64]) -> i64 {
    if values.is_empty() {
        return 0;
    }
    values.sort();
    values[(values.len() - 1) / 2]
}

/// Whether one payer's deposits (oldest first) look like income.
pub fn suggest(deposits: &[Deposit]) -> Option<Suggestion> {
    let dates: Vec<NaiveDate> = deposits.iter().map(|d| d.posted_date).collect();
    let cadence = detect_cadence(&dates);
    let payroll = deposits.iter().any(|d| defaults::PAYROLL.is_match(&d.description.to_uppercase()));
    if cadence.is_none() && !payroll {
        return None;
    }
    summarize(deposits)
}

/// How often and how much, regular or not.
pub fn summarize(deposits: &[Deposit]) -> Option<Suggestion> {
    let last = deposits.last()?;
    let cadence = detect_cadence(&deposits.iter().map(|d| d.posted_date).collect::<Vec<_>>());
    let mut amounts: Vec<i64> = deposits[deposits.len().saturating_sub(6)..].iter().map(|d| d.amount_cents).collect();
    Some(Suggestion {
        cadence: cadence.unwrap_or("irregular"),
        typical_amount_cents: median(&mut amounts),
        deposit_count: deposits.len() as i64,
        last_seen: last.posted_date,
    })
}

pub fn cadence_label(c: &str) -> &'static str {
    match c {
        "weekly" => "Weekly",
        "biweekly" => "Every 2 weeks",
        "semimonthly" => "Twice a month",
        "monthly" => "Monthly",
        _ => "Irregular",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn detects_pay_cadence() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let biweekly: Vec<_> = (0..6).map(|i| start + Duration::days(14 * i)).collect();
        assert_eq!(detect_cadence(&biweekly), Some("biweekly"));
        let monthly: Vec<_> = (1..=6).map(|m| NaiveDate::from_ymd_opt(2026, m, 1).unwrap()).collect();
        assert_eq!(detect_cadence(&monthly), Some("monthly"));
        let semi: Vec<_> = (1..=4).flat_map(|m| [1, 15].map(|d| NaiveDate::from_ymd_opt(2026, m, d).unwrap())).collect();
        assert_eq!(detect_cadence(&semi), Some("semimonthly"));
        assert_eq!(detect_cadence(&biweekly[..2]), None);
    }
}
