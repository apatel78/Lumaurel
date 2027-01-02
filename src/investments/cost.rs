//! Works out what a position cost when no source says (Plaid sends no cost for a workplace 401k or for crypto).
//! The purchases are in the transactions, so if they account for the shares held, they give the cost.
//! If they don't (older shares, a transfer in, a split), nothing is guessed.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// The share counts must agree this closely; crypto moved in arrives a little short because of network fees.
const TOLERANCE: f64 = 0.01;

/// "Deposit of 0.025000 ETH totaling $41.25." (how Robinhood words coins moved in from elsewhere).
static COINS_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bdeposit of ([0-9.]+) ([a-z0-9]+) totaling \$([0-9,.]+[0-9])").expect("valid"));

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    pub cents: i64,
    /// Part of it is the value of coins on the day they were moved in, which may not be what they first cost.
    pub includes_deposits: bool,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub date: NaiveDate,
    /// The ticker (or other id) Plaid gave for it.
    pub symbol: Option<String>,
    /// Plaid's own record.
    pub raw: Value,
}

enum Move {
    /// Shares and dollars in.
    In(f64, f64, bool),
    Out(f64),
    /// Shares moved some way that doesn't say what they cost.
    Unknown,
}

fn is_for(e: &Entry, symbol: Option<&str>, name: &str) -> bool {
    if let (Some(a), Some(b)) = (e.symbol.as_deref(), symbol)
        && a.eq_ignore_ascii_case(b) {
            return true;
        }
    // Workplace funds have no ticker, and each source makes up its own id: "FID GR CO POOL CL S - contribution".
    let (text, name) = (e.raw["name"].as_str().unwrap_or("").trim().to_lowercase(), name.trim().to_lowercase());
    name.len() >= 4 && text.strip_prefix(&name).is_some_and(|rest| rest.is_empty() || rest.starts_with(" - "))
}

fn movement(e: &Entry, symbol: Option<&str>, name: &str) -> Option<Move> {
    let text = e.raw["name"].as_str().unwrap_or("");
    if e.raw["type"] == "cash" {
        let c = COINS_IN.captures(text)?;
        let dollars: f64 = c[3].replace(',', "").parse().ok()?;
        return symbol.is_some_and(|s| s.eq_ignore_ascii_case(&c[2])).then(|| c[1].parse().map_or(Move::Unknown, |q| Move::In(q, dollars, true)));
    }
    let shares = e.raw["quantity"].as_f64().unwrap_or(0.0).abs();
    if shares == 0.0 || !is_for(e, symbol, name) {
        return None;
    }
    let dollars = e.raw["amount"].as_f64().unwrap_or(0.0).abs();
    Some(match e.raw["type"].as_str() {
        Some("buy") if dollars > 0.0 => Move::In(shares, dollars, false),
        Some("sell") => Move::Out(shares),
        _ => Move::Unknown,
    })
}

/// The cost of `held` shares at the average price paid, or None when these entries don't account for them all.
pub fn from_entries(entries: &[Entry], symbol: Option<&str>, name: &str, held: f64) -> Option<Cost> {
    if held <= 0.0 {
        return None;
    }
    let mut moves: Vec<(NaiveDate, Move)> = entries.iter().filter_map(|e| Some((e.date, movement(e, symbol, name)?))).collect();
    // Within a day the order isn't known: what came in is counted first.
    moves.sort_by_key(|(d, m)| (*d, matches!(m, Move::Out(_))));
    let (mut shares, mut dollars, mut includes_deposits) = (0.0f64, 0.0f64, false);
    for (_, m) in moves {
        match m {
            Move::In(q, d, deposit) => {
                shares += q;
                dollars += d;
                includes_deposits |= deposit;
            }
            // Sold more than was bought: some of it was here before the first entry.
            Move::Out(q) if q > shares * (1.0 + 1e-6) => return None,
            Move::Out(q) => {
                let left = (shares - q).max(0.0);
                dollars *= left / shares;
                shares = left;
            }
            Move::Unknown => return None,
        }
    }
    if shares <= 0.0 || (shares - held).abs() > held * TOLERANCE {
        return None;
    }
    // A sliver that differs (rounding, network fees) is taken at the same average price.
    Some(Cost { cents: (dollars * held / shares * 100.0).round() as i64, includes_deposits })
}

/// A held position no source gave a cost for.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Position {
    pub shown: Uuid,
    pub security_id: i64,
    pub symbol: Option<String>,
    pub name: String,
    pub quantity: f64,
}

/// A cost you typed for a position: the total, for how many shares, and when.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Typed {
    shown: Uuid,
    security_id: i64,
    cost_cents: i64,
    quantity: f64,
    set_on: NaiveDate,
}

/// What a typed cost comes to for the shares held now. Fewer shares keep the average; more need the purchases
/// made since to explain them, or it no longer says what the position cost.
fn from_typed(t: &Typed, p: &Position, copies: &[(Uuid, Vec<Entry>)]) -> Option<Cost> {
    if p.quantity <= t.quantity * (1.0 + 1e-6) {
        return Some(Cost { cents: (t.cost_cents as f64 * p.quantity / t.quantity).round() as i64, includes_deposits: false });
    }
    let since = copies.iter().find_map(|(_, all)| {
        let later: Vec<Entry> = all.iter().filter(|e| e.date > t.set_on).cloned().collect();
        from_entries(&later, p.symbol.as_deref(), &p.name, p.quantity - t.quantity)
    })?;
    Some(Cost { cents: t.cost_cents + since.cents, ..since })
}

/// Costs for the positions you typed one for (the last field says so), or that their own account's entries
/// explain (or those of its copy through another source). `until`: as of that day, for positions held then.
pub async fn work_out(db: &mut PgConnection, positions: &[Position], until: Option<NaiveDate>) -> sqlx::Result<Vec<(Uuid, i64, Cost, bool)>> {
    if positions.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<Uuid> = positions.iter().map(|p| p.shown).collect();
    let rows: Vec<(Uuid, Uuid, NaiveDate, Option<String>, Value)> = sqlx::query_as(
        "SELECT coalesce(a.duplicate_of, a.id), a.id, t.posted_date, t.payee_raw, t.raw
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE coalesce(a.duplicate_of, a.id) = ANY($1) AND t.raw ? 'investment_transaction_id' AND t.merged_from IS NULL AND NOT t.pending AND ($2::date IS NULL OR t.posted_date <= $2)
         ORDER BY a.id, t.posted_date, t.id",
    )
    .bind(&ids)
    .bind(until)
    .fetch_all(&mut *db)
    .await?;
    // Typed on the copy that counted at the time, which may be the other one now.
    let typed: Vec<Typed> = sqlx::query_as(
        "SELECT coalesce(a.duplicate_of, a.id) AS shown, c.security_id, c.cost_cents, c.quantity::float8 AS quantity, c.set_on
         FROM holding_costs c JOIN accounts a ON a.id = c.account_id WHERE coalesce(a.duplicate_of, a.id) = ANY($1)
         ORDER BY a.duplicate_of IS NOT NULL, c.set_on DESC",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    // Each copy's entries are taken alone, so two copies of one purchase never add up.
    let mut by_copy: HashMap<Uuid, Vec<(Uuid, Vec<Entry>)>> = HashMap::new();
    for (shown, copy, date, symbol, raw) in rows {
        let copies = by_copy.entry(shown).or_default();
        if copies.last().is_none_or(|(id, _)| *id != copy) {
            copies.push((copy, vec![]));
        }
        copies.last_mut().expect("just added").1.push(Entry { date, symbol, raw });
    }
    Ok(positions
        .iter()
        .filter_map(|p| {
            let copies = by_copy.get(&p.shown).map(Vec::as_slice).unwrap_or_default();
            if let Some(cost) = typed.iter().find(|t| t.shown == p.shown && t.security_id == p.security_id).and_then(|t| from_typed(t, p, copies)) {
                return Some((p.shown, p.security_id, cost, true));
            }
            let cost = copies.iter().find_map(|(_, e)| from_entries(e, p.symbol.as_deref(), &p.name, p.quantity))?;
            Some((p.shown, p.security_id, cost, false))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(day: u32, symbol: Option<&str>, kind: &str, name: &str, quantity: f64, amount: f64) -> Entry {
        Entry { date: NaiveDate::from_ymd_opt(2026, 11, day).unwrap(), symbol: symbol.map(Into::into), raw: json!({ "type": kind, "name": name, "quantity": quantity, "amount": amount }) }
    }
    fn exact(cents: i64) -> Option<Cost> {
        Some(Cost { cents, includes_deposits: false })
    }

    #[test]
    fn plan_contributions_add_up_even_when_the_fund_ids_differ() {
        let list = [
            e(13, Some("857444202"), "buy", "SS S&P 500 INDEX I - contribution", 0.048, 100.0),
            e(14, Some("857444202"), "buy", "SS S&P 500 INDEX I - contribution", 0.049, 100.0),
            e(15, Some("857444202"), "buy", "SS S&P 500 INDEX I - contribution", 0.052, 100.0),
            e(15, None, "buy", "LSV LGE CP VALUE EQ - contribution", 0.876, 50.0),
        ];
        assert_eq!(from_entries(&list, Some("ON6O"), "Ss S&P 500 Index I", 0.149), exact(30_000));
        assert_eq!(from_entries(&list, Some("ON6O"), "Ss S&P 500", 0.149), None, "a name that only starts the same is another fund");
    }

    #[test]
    fn a_typed_cost_follows_later_sales_and_purchases() {
        let set_on = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        let t = Typed { shown: Uuid::nil(), security_id: 1, cost_cents: 10_000, quantity: 10.0, set_on };
        let p = |quantity| Position { shown: Uuid::nil(), security_id: 1, symbol: Some("X".into()), name: "X Corp".into(), quantity };
        let copies = [(Uuid::nil(), vec![e(5, Some("X"), "buy", "Bought X", 10.0, 999.0), e(12, Some("X"), "buy", "Bought X", 2.0, 50.0)])];
        assert_eq!(from_typed(&t, &p(10.0), &copies), exact(10_000));
        assert_eq!(from_typed(&t, &p(5.0), &copies), exact(5_000), "half sold");
        assert_eq!(from_typed(&t, &p(12.0), &copies), exact(15_000), "bought since");
        assert_eq!(from_typed(&t, &p(20.0), &copies), None, "shares nothing explains");
    }

    #[test]
    fn coins_moved_in_count_at_that_days_value_and_say_so() {
        let list = [
            e(8, Some("BTC"), "buy", "buy 0.02000000 BTC for $50000.00 each - PURCHASED", 0.02000000, 1000.0),
            e(19, None, "cash", "Deposit of 0.002000 BTC totaling $90.50. - DEPOSIT", 0.0, -90.50),
            e(19, None, "cash", "Deposit of 0.025000 ETH totaling $1,025.50. - DEPOSIT", 0.0, -1025.50),
        ];
        let btc = from_entries(&list, Some("BTC"), "Bitcoin", 0.02197000).unwrap();
        assert!(btc.includes_deposits && (108_800..109_051).contains(&btc.cents), "{btc:?}");
        assert_eq!(from_entries(&list, Some("ETH"), "Ethereum", 0.025000), Some(Cost { cents: 102_550, includes_deposits: true }));
    }

    #[test]
    fn sales_leave_the_average_cost_and_unexplained_shares_get_none() {
        let buy = |d, q, a| e(d, Some("X"), "buy", "Bought X", q, a);
        let sell = |d, q: f64| e(d, Some("X"), "sell", "Sold X", -q, -999.0);
        assert_eq!(from_entries(&[buy(1, 10.0, 100.0), buy(2, 10.0, 300.0), sell(3, 5.0)], Some("X"), "X Corp", 15.0), exact(30_000));
        assert_eq!(from_entries(&[buy(1, 10.0, 100.0)], Some("X"), "X Corp", 12.0), None, "older shares");
        assert_eq!(from_entries(&[sell(1, 5.0), buy(2, 10.0, 100.0)], Some("X"), "X Corp", 10.0), None, "sold before buying");
        assert_eq!(from_entries(&[buy(1, 10.0, 100.0), e(2, Some("X"), "transfer", "Split", 10.0, 0.0)], Some("X"), "X Corp", 20.0), None, "a transfer or split");
        assert_eq!(from_entries(&[], Some("X"), "X Corp", 1.0), None);
    }
}
