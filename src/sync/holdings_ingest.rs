//! Records what an account holds on a date. Lots of the same security are
//! combined. Re-syncing the same day replaces that day's rows (and any cost
//! basis a duplicate lent them, which `dedupe::merge` re-checks afterwards).

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::investments::names;
use crate::models::{guess_security_type, security_key};
use crate::providers::Holding;

struct Merged {
    symbol: Option<String>,
    name: String,
    units: Decimal,
    value: i64,
    cost: Option<i64>,
    price: Option<i64>,
}

pub async fn ingest(
    db: &mut PgConnection,
    account_id: Uuid,
    as_of: NaiveDate,
    holdings: &[Holding],
    source: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<usize> {
    if holdings.is_empty() {
        return Ok(0);
    }
    let mut merged: BTreeMap<String, Merged> = BTreeMap::new();
    for h in holdings {
        let key = security_key(h.symbol.as_deref(), &h.name);
        let a = merged.entry(key).or_insert_with(|| Merged {
            symbol: h.symbol.clone(),
            name: h.name.clone(),
            units: Decimal::ZERO,
            value: 0,
            cost: Some(0),
            price: h.price_cents,
        });
        a.cost = match (a.cost, h.cost_basis_cents) {
            (Some(x), Some(y)) => Some(x + y),
            _ => None,
        };
        a.price = a.price.or(h.price_cents);
        a.units += h.quantity;
        a.value += h.market_value_cents;
    }
    let mut ids: Vec<i64> = vec![];
    for (key, h) in &merged {
        let junk = names::is_junk(&h.name);
        let sec_id: i64 = sqlx::query_scalar(
            "INSERT INTO securities (source_key, symbol, name, security_type) VALUES ($1, $2, $3, $4)
             -- A file's wording doesn't rename a security your other accounts already hold, and neither does a non-name (1.000 shares of FIG).
             ON CONFLICT (source_key) DO UPDATE SET name = CASE WHEN $5 = 'csv' OR $6 THEN securities.name ELSE excluded.name END,
               security_type = CASE WHEN securities.type_locked OR $5 = 'csv' OR $6 THEN securities.security_type ELSE excluded.security_type END
             RETURNING id",
        )
        .bind(key)
        .bind(h.symbol.as_ref().map(|s| s.to_uppercase()))
        .bind(if junk { h.symbol.as_ref().map_or(h.name.clone(), |s| s.to_uppercase()) } else { h.name.clone() })
        .bind(guess_security_type(h.symbol.as_deref(), &h.name))
        .bind(source)
        .bind(junk)
        .fetch_one(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, price_cents, market_value_cents, cost_basis_cents, source, recorded_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (account_id, security_id, as_of_date) DO UPDATE SET quantity = excluded.quantity, price_cents = excluded.price_cents,
               market_value_cents = excluded.market_value_cents, cost_basis_cents = excluded.cost_basis_cents, cost_basis_from = NULL,
               source = excluded.source,
               recorded_at = excluded.recorded_at",
        )
        .bind(account_id)
        .bind(sec_id)
        .bind(as_of)
        .bind(h.units)
        .bind(h.price)
        .bind(h.value)
        .bind(h.cost)
        .bind(source)
        .bind(now)
        .execute(&mut *db)
        .await?;
        ids.push(sec_id);
    }
    sqlx::query("DELETE FROM holding_snapshots WHERE account_id = $1 AND as_of_date = $2 AND NOT (security_id = ANY($3))")
        .bind(account_id)
        .bind(as_of)
        .bind(&ids)
        .execute(&mut *db)
        .await?;
    Ok(merged.len())
}
