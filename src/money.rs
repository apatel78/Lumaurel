//! Money is always whole cents in an `i64`, never a float.

use rust_decimal::prelude::*;
use std::sync::LazyLock;

use regex::Regex;

use crate::util::delimit;

static DOLLARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A([+-])?(\d+)?(?:\.(\d{0,2}))?\z").unwrap());
/// Commas only where they group thousands: "1,234.50", not "12,50" (which would be read as 1,250).
static GROUPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[+-]?\d{1,3}(,\d{3})+(\.\d*)?\z").unwrap());
static DECIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\s*([+-])?(\d*)(?:\.(\d*))?\s*\z").unwrap());

/// Largest amount accepted from a file or provider ($100 billion). Anything bigger is bad
/// data, and would overflow the totals (sums of cents) further down.
pub const MAX_CENTS: i64 = 10_000_000_000_000;

/// "12.34", "-1,234.5", "$0.07" to cents. At most 2 decimals.
pub fn parse_dollars(input: &str) -> Result<i64, String> {
    let bad = || format!("Not a dollar amount: \"{input}\"");
    let typed: String = input.chars().filter(|c| *c != '$' && !c.is_whitespace()).map(|c| if c == '−' { '-' } else { c }).collect();
    if typed.contains(',') && !GROUPED.is_match(&typed) {
        return Err(bad());
    }
    let cleaned = typed.replace(',', "");
    let m = DOLLARS.captures(&cleaned).ok_or_else(bad)?;
    let whole = m.get(2).map(|g| g.as_str()).unwrap_or("");
    let frac = m.get(3).map(|g| g.as_str()).unwrap_or("");
    if whole.is_empty() && frac.is_empty() {
        return Err(bad());
    }
    let whole: i64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| bad())? };
    let frac_cents: i64 = format!("{frac}00")[..2].parse().unwrap_or(0);
    let cents = whole.checked_mul(100).and_then(|w| w.checked_add(frac_cents)).filter(|c| *c <= MAX_CENTS).ok_or_else(bad)?;
    Ok(if m.get(1).map(|g| g.as_str()) == Some("-") { -cents } else { cents })
}

/// A provider's decimal string ("-1234.5", "12.3456") to cents, rounding half away from zero.
pub fn parse_decimal(input: &str) -> Result<i64, String> {
    let bad = || format!("Not a decimal amount: \"{input}\"");
    let m = DECIMAL.captures(input).ok_or_else(bad)?;
    let whole = m.get(2).map(|g| g.as_str()).unwrap_or("");
    let frac = m.get(3).map(|g| g.as_str()).unwrap_or("");
    if whole.is_empty() && frac.is_empty() {
        return Err(bad());
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    let frac = if frac.is_empty() { "0" } else { frac };
    let d = Decimal::from_str(&format!("{whole}.{frac}")).map_err(|_| bad())?;
    let cents = (d * Decimal::from(100))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .to_i64()
        .filter(|c| *c <= MAX_CENTS)
        .ok_or_else(bad)?;
    Ok(if m.get(1).map(|g| g.as_str()) == Some("-") { -cents } else { cents })
}

/// A JSON number (as f64) to cents, via its shortest decimal form.
pub fn from_f64(v: f64) -> Result<i64, String> {
    parse_decimal(&format_f64(v))
}

/// Shortest exact decimal text for a float ("0.1" not "0.1000000000000000055").
pub fn format_f64(v: f64) -> String {
    let s = format!("{v}");
    if s.contains('e') || s.contains('E') {
        Decimal::from_f64(v).map(|d| d.normalize().to_string()).unwrap_or(s)
    } else {
        s
    }
}

/// 123456 -> "$1,234.56", -5 -> "-$0.05", and no cents when there are none: "$1,850".
pub fn format(cents: i64) -> String {
    let neg = cents < 0;
    let abs = cents.unsigned_abs();
    let cents = if abs.is_multiple_of(100) { String::new() } else { format!(".{:02}", abs % 100) };
    format!("{}${}{cents}", if neg { "-" } else { "" }, delimit((abs / 100) as i64))
}

/// Like `format`, rounded to the nearest dollar when you've asked for rounded figures.
pub fn shown(cents: i64, rounded: bool) -> String {
    format(if rounded { cents.saturating_add(50 * cents.signum()) / 100 * 100 } else { cents })
}

/// Plain signed decimal ("-1234.50") that spreadsheets read as a number.
pub fn to_decimal(cents: i64) -> String {
    let abs = cents.unsigned_abs();
    format!("{}{}.{:02}", if cents < 0 { "-" } else { "" }, abs / 100, abs % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_dollars_as_whole_cents() {
        assert_eq!(parse_dollars("1,234.56"), Ok(123_456));
        assert_eq!(parse_dollars("-$5"), Ok(-500));
        assert_eq!(parse_dollars("0.7"), Ok(70));
        assert_eq!(parse_dollars(".07"), Ok(7));
        assert_eq!(parse_dollars("−$1,234,567.8"), Ok(-123_456_780));
        for bad in ["abc", "12,50", "1,2,3", "1234,567", ",500", "1,234,56", "1,234.5,6"] {
            assert!(parse_dollars(bad).is_err(), "{bad}");
        }
        assert!(parse_dollars("1.234").is_err());
        assert!(parse_dollars("").is_err());
        assert_eq!(format(-123_456), "-$1,234.56");
        assert_eq!(format(5), "$0.05");
        assert_eq!(format(100_000_000), "$1,000,000");
        assert_eq!(format(150), "$1.50");
        assert_eq!((shown(123_450, true), shown(-123_449, true), shown(-40, true)), ("$1,235".into(), "-$1,234".into(), "$0".into()));
    }

    #[test]
    fn parses_provider_decimals_rounding_half_away_from_zero() {
        assert_eq!(parse_decimal("-1234.5"), Ok(-123_450));
        assert_eq!(parse_decimal("12.345"), Ok(1235));
        assert_eq!(parse_decimal("-12.345"), Ok(-1235));
        assert_eq!(parse_decimal(" 7 "), Ok(700));
        assert!(parse_decimal("1e5").is_err());
        assert_eq!(from_f64(0.1), Ok(10));
        assert_eq!(to_decimal(-123_450), "-1234.50");
    }
}
