//! The rate a high-yield savings (HYSA) account pays. No bank feed sends it, so it comes from, in this order:
//! what you typed, a rate in the account's own name ("Individual 3.80% APY"), or an estimate from the
//! interest it actually paid.

use chrono::{Duration, NaiveDate};
use regex::Regex;
use serde::Serialize;
use sqlx::PgConnection;
use std::sync::LazyLock;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Apy {
    /// Percent, like 3.8.
    pub percent: f64,
    /// "yours", "name" or "estimated".
    pub source: &'static str,
    /// How the number was found, for the screen.
    pub note: &'static str,
}

static IN_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d{1,2}(?:\.\d{1,3})?)\s*%\s*(?:apy|yield)|(?:apy|yield)\s*(?:of\s*)?(\d{1,2}(?:\.\d{1,3})?)\s*%").unwrap());

/// A rate written in the account's name, like "Individual 3.80% APY (6104)".
pub fn from_name(name: &str) -> Option<f64> {
    let c = IN_NAME.captures(name)?;
    let v: f64 = c.get(1).or_else(|| c.get(2))?.as_str().parse().ok()?;
    (v > 0.0 && v < 25.0).then_some(v)
}

/// The yearly rate implied by interest paid over a stretch of days on an average balance, compounding.
pub fn estimate(interest_cents: i64, average_balance_cents: f64, days: i64) -> Option<f64> {
    if interest_cents <= 0 || average_balance_cents <= 0.0 || days < 30 {
        return None;
    }
    let apy = ((1.0 + interest_cents as f64 / average_balance_cents).powf(365.0 / days as f64) - 1.0) * 100.0;
    // Deposits and withdrawals blur an estimate; anything outside a sane range isn't a rate.
    (0.01..=15.0).contains(&apy).then_some((apy * 100.0).round() / 100.0)
}

/// The rate to show for an account, and where it came from.
pub async fn for_id(db: &mut PgConnection, id: Uuid, name: &str, today: NaiveDate) -> sqlx::Result<Option<Apy>> {
    let bps: Option<i32> = sqlx::query_scalar("SELECT interest_rate_bps FROM accounts WHERE id = $1").bind(id).fetch_one(&mut *db).await?;
    for_account(db, id, name, bps, today).await
}

pub async fn for_account(db: &mut PgConnection, id: Uuid, name: &str, manual_bps: Option<i32>, today: NaiveDate) -> sqlx::Result<Option<Apy>> {
    if let Some(bps) = manual_bps {
        return Ok(Some(Apy { percent: f64::from(bps) / 100.0, source: "yours", note: "Set by you" }));
    }
    if let Some(percent) = from_name(name) {
        return Ok(Some(Apy { percent, source: "name", note: "From the account's name" }));
    }
    // Interest paid over up to 90 days, against the average balance over the same stretch.
    let oldest: Option<NaiveDate> =
        sqlx::query_scalar("SELECT least((SELECT min(as_of_date) FROM balance_snapshots WHERE account_id = $1), (SELECT min(posted_date) FROM transactions WHERE account_id = $1))")
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
    let Some(oldest) = oldest else { return Ok(None) };
    let since = oldest.max(today - Duration::days(90));
    let days = (today - since).num_days();
    let (interest, payments): (Option<i64>, i64) = sqlx::query_as(
        "SELECT sum(amount_cents)::bigint, count(*) FROM transactions
         WHERE account_id = $1 AND NOT pending AND amount_cents > 0 AND posted_date >= $2 AND (kind = 'interest' OR description_raw ~* 'interest')",
    )
    .bind(id)
    .bind(since)
    .fetch_one(&mut *db)
    .await?;
    if payments < 2 {
        return Ok(None);
    }
    let average: Option<f64> = sqlx::query_scalar("SELECT avg(balance_cents)::float8 FROM balance_snapshots WHERE account_id = $1 AND as_of_date >= $2")
        .bind(id)
        .bind(since)
        .fetch_one(&mut *db)
        .await?;
    Ok(estimate(interest.unwrap_or(0), average.unwrap_or(0.0), days).map(|percent| Apy { percent, source: "estimated", note: "Estimated from the interest it paid lately" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_rate_in_an_account_name() {
        assert_eq!(from_name("Individual 3.80% APY (6104)"), Some(3.8));
        assert_eq!(from_name("High Yield Savings - 4.25 % APY"), Some(4.25));
        assert_eq!(from_name("APY 4.1%"), Some(4.1));
        assert_eq!(from_name("Savings (1234)"), None);
        assert_eq!(from_name("Account 2.5%"), None, "a percent alone isn't a yield");
    }

    #[test]
    fn estimates_a_yearly_rate_from_interest_paid() {
        // $10,000 earning 4% a year pays about $98 in 90 days.
        let apy = estimate(9_800, 1_000_000.0, 90).unwrap();
        assert!((apy - 4.0).abs() < 0.2, "{apy}");
        assert_eq!(estimate(0, 1_000_000.0, 90), None);
        assert_eq!(estimate(500, 1_000_000.0, 10), None, "too little time to say");
        assert_eq!(estimate(900_000, 1_000_000.0, 90), None, "not a believable rate");
    }
}
