//! Spots stays away from home in the transactions, to offer as trips. Nothing is grouped until you say so.

use std::sync::LazyLock;

use chrono::{Duration, NaiveDate};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::categorize::payees;
use crate::models::settings;

const DISMISSED: &str = "trip_suggestions_dismissed";
/// Charges this many days apart still belong to one stay.
const GAP_DAYS: i64 = 4;

static STAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(HOTELS?|INN|MOTEL|RESORT|SUITES|HOSTEL|AIRBNB|VRBO|MARRIOTT|HILTON|HYATT|SHERATON|WESTIN|DOUBLETREE|RADISSON|WYNDHAM|BEST WESTERN|BOOKING\.COM)\b").expect("valid")
});
static TRAVEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(AIRLINES?|AIRWAYS|JETBLUE|DELTA AIR|UNITED AIR|AMERICAN AIR|SOUTHWEST|SWA|SPIRIT AIR|AMTRAK|HERTZ|AVIS|ENTERPRISE RENT)\b").expect("valid")
});

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Charge {
    pub id: Uuid,
    pub posted_date: NaiveDate,
    pub amount_cents: i64,
    pub payee_normalized: String,
    pub description_raw: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Suggestion {
    /// Its first charge, which is also how a dismissed one is remembered.
    pub key: Uuid,
    pub places: Vec<String>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub total_cents: i64,
    pub ids: Vec<Uuid>,
}

/// Groups travel charges (oldest first) that are close together. A flight alone is a booking, whose date says
/// nothing about when you went, so each group needs somewhere you stayed.
pub fn group(charges: &[Charge]) -> Vec<Suggestion> {
    let is = |re: &Regex, c: &Charge| re.is_match(&format!("{} {}", c.payee_normalized, c.description_raw).to_uppercase());
    let mut groups: Vec<Vec<&Charge>> = vec![];
    for c in charges.iter().filter(|c| is(&STAY, c) || is(&TRAVEL, c)) {
        match groups.last_mut() {
            Some(g) if (c.posted_date - g[g.len() - 1].posted_date).num_days() <= GAP_DAYS => g.push(c),
            _ => groups.push(vec![c]),
        }
    }
    let mut out: Vec<Suggestion> = groups
        .into_iter()
        .filter(|g| g.iter().any(|c| is(&STAY, c)))
        .map(|g| {
            let mut places: Vec<String> = vec![];
            for c in &g {
                let name = payees::display(&c.payee_normalized);
                if !places.contains(&name) {
                    places.push(name);
                }
            }
            Suggestion {
                key: g[0].id,
                places,
                start_date: g[0].posted_date,
                end_date: g[g.len() - 1].posted_date,
                total_cents: -g.iter().map(|c| c.amount_cents).sum::<i64>(),
                ids: g.iter().map(|c| c.id).collect(),
            }
        })
        .collect();
    out.reverse();
    out
}

async fn dismissed(db: &mut PgConnection) -> sqlx::Result<Vec<Uuid>> {
    Ok(settings::get(db, DISMISSED).await?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
}

/// Stays from the last year that aren't in a trip, during one, or dismissed. Newest first.
pub async fn suggestions(db: &mut PgConnection, today: NaiveDate) -> sqlx::Result<Vec<Suggestion>> {
    let charges: Vec<Charge> = sqlx::query_as(
        "SELECT t.id, t.posted_date, t.amount_cents, t.payee_normalized, t.description_raw
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE NOT a.hidden AND t.trip_id IS NULL AND t.amount_cents < 0 AND t.kind = 'expense' AND t.posted_date >= $1
           AND NOT EXISTS (SELECT 1 FROM trips tr WHERE t.posted_date BETWEEN tr.start_date - 1 AND tr.end_date + 1)
         ORDER BY t.posted_date, t.id",
    )
    .bind(today - Duration::days(365))
    .fetch_all(&mut *db)
    .await?;
    let gone = dismissed(db).await?;
    Ok(group(&charges).into_iter().filter(|s| !s.ids.iter().any(|id| gone.contains(id))).take(5).collect())
}

/// Never offer this one again.
pub async fn dismiss(db: &mut PgConnection, key: Uuid) -> sqlx::Result<()> {
    let mut all = dismissed(&mut *db).await?;
    if !all.contains(&key) {
        all.push(key);
    }
    settings::set(db, DISMISSED, &json!(all)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stay_is_offered_but_flights_alone_are_not() {
        let c = |n: u128, day: u32, payee: &str| Charge {
            id: Uuid::from_u128(n),
            posted_date: NaiveDate::from_ymd_opt(2026, 10, day).unwrap(),
            amount_cents: -1_000,
            payee_normalized: payee.into(),
            description_raw: payee.into(),
        };
        let s = group(&[c(1, 2, "JETBLUE"), c(2, 12, "SOUTHWEST AIRLINES"), c(3, 13, "QDOBA"), c(4, 14, "HOLIDAY INN"), c(5, 18, "HOLIDAY INN"), c(6, 28, "KLM ROYAL DUTCH AIRLINES")]);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].start_date.to_string(), s[0].end_date.to_string(), s[0].total_cents), ("2026-10-12".into(), "2026-10-18".into(), 3_000));
        assert_eq!(s[0].places, ["Southwest Airlines", "Holiday Inn"]);
        assert!(group(&[c(1, 1, "WINN DIXIE"), c(2, 2, "DINNER BELL")]).is_empty());
    }
}
