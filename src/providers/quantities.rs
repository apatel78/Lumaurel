//! Share quantities are exact decimals (10 decimal places at most); money stays in cents.

use rust_decimal::prelude::*;

pub fn parse(q: Option<&str>) -> Option<Decimal> {
    let s = q?.trim();
    if s.is_empty() {
        return None;
    }
    Decimal::from_str(s).or_else(|_| Decimal::from_scientific(s)).ok().map(|d| d.trunc_with_scale(10))
}

/// "25", "0.0521" (no trailing zeros).
pub fn format(q: &Decimal) -> String {
    q.normalize().to_string()
}

/// Price per share in cents: value / quantity, half away from zero.
pub fn price_per_share(market_value_cents: i64, quantity: &Decimal) -> Option<i64> {
    if quantity.is_zero() {
        return None;
    }
    Decimal::from(market_value_cents)
        .checked_div(*quantity)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .to_i64()
}

/// Cost per share times quantity, rounded to the cent.
pub fn total_from_per_share(per_share_cents: i64, quantity: &Decimal) -> Option<i64> {
    (Decimal::from(per_share_cents) * quantity).round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero).to_i64()
}
