//! Value series, contributions, performance and holdings for a group of accounts.

use std::collections::HashMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::performance::{self, Perf, Series, PERIODS};
use super::cost;
use crate::models::{settings, Account};
use crate::providers::quantities;
use crate::util::parse_iso_date;

pub const PERIOD_KEY: &str = "ui:period";

#[derive(Clone, Debug)]
pub struct Period {
    pub key: String,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

pub struct Group {
    pub perf: Perf,
    pub per_account: HashMap<Uuid, Perf>,
    pub chart: Series,
}

#[derive(Clone, Debug)]
pub struct Holding {
    pub security_id: i64,
    pub symbol: Option<String>,
    pub name: String,
    pub security_type: String,
    pub quantity: String,
    pub price_cents: Option<i64>,
    pub value_cents: i64,
    pub cost_basis_cents: Option<i64>,
    pub start_value_cents: Option<i64>,
    pub accounts: Vec<String>,
    pub as_of_date: NaiveDate,
    /// Set when no source gave the cost and it was worked out: "purchases", "yours" when you typed it, or
    /// "deposits" when part of it is the value of coins on the day they were moved in.
    pub cost_from: Option<&'static str>,
}

impl Holding {
    pub fn gain_cents(&self) -> Option<i64> {
        self.cost_basis_cents.map(|c| self.value_cents - c)
    }
    pub fn period_change_cents(&self) -> Option<i64> {
        self.start_value_cents.map(|s| self.value_cents - s)
    }
}

/// ?p=1M (or ?p=custom&from=&to=). With no ?p, your last choice is used so Home, Investments and HSA agree.
pub async fn period(db: &mut PgConnection, p: Option<&str>, from: Option<&str>, to: Option<&str>) -> sqlx::Result<Period> {
    let key = p.map(|s| s.to_uppercase());
    if key.as_deref() == Some("CUSTOM")
        && let Some(f) = from.and_then(parse_iso_date) {
            return Ok(Period { key: "custom".into(), from: Some(f), to: to.and_then(parse_iso_date) });
        }
    if let Some(k) = key.filter(|k| PERIODS.contains(&k.as_str())) {
        settings::set(db, PERIOD_KEY, &json!(k)).await?;
        return Ok(Period { key: k, from: None, to: None });
    }
    let saved = settings::get(db, PERIOD_KEY).await?.and_then(|v| v.as_str().map(String::from));
    let key = saved.filter(|s| PERIODS.contains(&s.as_str())).unwrap_or_else(|| "1M".into());
    Ok(Period { key, from: None, to: None })
}

pub async fn accounts(db: &mut PgConnection, types: &[&str]) -> sqlx::Result<Vec<Account>> {
    Ok(Account::visible(db).await?.into_iter().filter(|a| types.contains(&a.account_type.as_str())).collect())
}

/// Each account's balance snapshots (its total value, stored sign), oldest first.
pub async fn value_series(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, Series>> {
    let mut out: HashMap<Uuid, Series> = ids.iter().map(|id| (*id, vec![])).collect();
    let rows: Vec<(Uuid, NaiveDate, i64)> =
        sqlx::query_as("SELECT account_id, as_of_date, balance_cents FROM balance_snapshots WHERE account_id = ANY($1) ORDER BY as_of_date")
            .bind(ids)
            .fetch_all(db)
            .await?;
    for (id, d, c) in rows {
        out.entry(id).or_default().push((d, c));
    }
    Ok(out)
}

/// One time money went in (+) or out (-) of an account of yours.
pub struct Move {
    pub date: NaiveDate,
    pub cents: i64,
    /// Money back from something the account paid for: less spent, not a deposit.
    pub refund: bool,
}

/// Money you moved into (+) or out of (-) these accounts: matched transfers, deposits and withdrawals that say so
/// (contribution, ACH, rollover, employer, or the checking account it came from), the bills an HSA pays, and what you typed in yourself, whatever you called
/// it. Dividends, interest, buys, sells and fees are market activity, not contributions.
pub async fn moves(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, Vec<Move>>> {
    let mut out: HashMap<Uuid, Vec<Move>> = ids.iter().map(|id| (*id, vec![])).collect();
    if ids.is_empty() {
        return Ok(out);
    }
    let rows: Vec<(Uuid, NaiveDate, i64, bool, bool)> = sqlx::query_as(
        r"SELECT t.account_id, t.posted_date, t.amount_cents, t.kind = 'refund',
          a.account_type = 'hsa' AND t.kind = 'expense' AND t.description_raw !~* '(TRANSFER|JOURNAL|ROLLOVER)'
        FROM transactions t JOIN accounts a ON a.id = t.account_id LEFT JOIN categories c ON c.id = t.category_id
        WHERE t.account_id = ANY($1) AND NOT t.pending
          AND (t.kind = 'transfer'
            OR (t.description_raw !~* '(DIVIDEND|INTEREST|REINVEST|\mBUY\M|BOUGHT|\mSELL\M|SOLD|\mFEE\M)'
              AND ((t.kind IN ('income', 'investment', 'expense')
                  AND t.description_raw ~* '(DEPOSIT|CONTRIB|TRANSFER|\mACH\M|\mEFT\M|\mWIRE\M|ROLLOVER|WITHDRAW|DISTRIBUTION|EMPLOYER|PAYROLL|JOURNAL|\mCHECKING\M|\mSAVINGS\M)')
                OR (a.account_type = 'hsa' AND t.kind IN ('expense', 'refund'))
                OR (t.source_txn_id LIKE 'by-hand:%' AND t.kind IN ('income', 'investment', 'expense', 'refund')
                  AND coalesce(c.key, '') NOT IN ('interest', 'dividends')))))
        ORDER BY 2, t.id",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    let mut bills: std::collections::HashSet<(Uuid, NaiveDate, i64)> = Default::default();
    for (id, date, cents, refund, bill) in rows {
        let list = out.entry(id).or_default();
        // A bill an HSA paid is money that left, even when the same amount was put in that day to cover it.
        if bill {
            bills.insert((id, date, cents));
            list.push(Move { date, cents, refund });
            continue;
        }
        // The same amount in and out on one day moved inside the account (from its cash to its funds), not into it.
        if let Some(i) = list.iter().rposition(|m| m.date == date && m.cents == -cents && !m.refund && !refund && !bills.contains(&(id, date, m.cents))) {
            list.remove(i);
        } else {
            list.push(Move { date, cents, refund });
        }
    }
    Ok(out)
}

/// The same, as dates and amounts.
pub async fn contributions(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, Series>> {
    Ok(moves(db, ids).await?.into_iter().map(|(id, list)| (id, list.into_iter().map(|m| (m.date, m.cents)).collect())).collect())
}

pub async fn performance(db: &mut PgConnection, ids: &[Uuid], period: &Period, today: NaiveDate) -> sqlx::Result<Group> {
    let series_by = value_series(db, ids).await?;
    let mut flows_by = contributions(db, ids).await?;
    let lists: Vec<&Series> = ids.iter().filter_map(|id| series_by.get(id)).collect();
    let series = performance::combine(&lists);
    let last_date = series.last().map(|(d, _)| *d).unwrap_or(today);
    let finish = match period.to {
        Some(to) if period.key == "custom" && to < last_date => to,
        _ => last_date,
    };
    let first = series.first().map(|(d, _)| *d);
    let previous = series.iter().rev().find(|(d, _)| *d < finish).map(|(d, _)| *d);
    let start = performance::period_start(&period.key, finish, first, previous, period.from);
    // An account first seen during the period (just linked, or a new manual one) had no value
    // at the start; its first balance is money arriving, not market gain.
    let mut openings: Series = vec![];
    for (id, s) in &series_by {
        if let Some(&(d, v)) = s.first()
            && d > start
            && d <= finish
        {
            let f = flows_by.entry(*id).or_default();
            // Deposits up to that day are already in that first balance.
            f.retain(|(fd, _)| *fd > d);
            openings.push((d, v));
        }
    }
    let mut later: Series = flows_by.values().flatten().copied().collect();
    let mut flows: Series = later.iter().chain(&openings).copied().collect();
    flows.sort_by_key(|(d, _)| *d);
    later.sort_by_key(|(d, _)| *d);
    let mut perf = performance::modified_dietz(
        start,
        finish,
        performance::value_on(&series, start).unwrap_or(0),
        performance::value_on(&series, finish).unwrap_or(0),
        &flows,
    );
    if !openings.is_empty() {
        perf.return_rate = performance::linked_return(start, finish, &series, &later, &openings);
    }
    let empty: Series = vec![];
    let per_account = ids
        .iter()
        .map(|id| {
            let s = series_by.get(id).unwrap_or(&empty);
            let f = flows_by.get(id).unwrap_or(&empty);
            // One that began partway through is measured from its first day.
            let from = s.first().map_or(start, |(d, _)| *d).clamp(start, finish);
            (*id, performance::modified_dietz(from, finish, performance::value_on(s, from).unwrap_or(0), performance::value_on(s, finish).unwrap_or(0), f))
        })
        .collect();
    let mut chart: Series = series.iter().filter(|(d, _)| *d >= start && *d <= finish).copied().collect();
    // Make sure the chart starts at the period start.
    if let Some(sv) = performance::value_on(&series, start)
        && chart.first().is_none_or(|(d, _)| *d != start) {
            chart.insert(0, (start, sv));
        }
    Ok(Group { perf, per_account, chart })
}

/// Each account's positions on its latest day ("cur"), with the cost a source gave when one did. $1 is the accounts.
const CURRENT: &str = "WITH src AS (
  -- Whose holdings stand for each account: its own, or, when it has none or only ones more than a week older,
  -- those of its copy through another source (the most recent). Shown under the account's own name.
  SELECT i AS shown, coalesce((
    SELECT d.id FROM accounts d JOIN LATERAL (SELECT max(as_of_date) AS m FROM holding_snapshots WHERE account_id = d.id) dl ON true
    WHERE d.duplicate_of = i AND dl.m > coalesce((SELECT max(as_of_date) FROM holding_snapshots WHERE account_id = i), '-infinity'::date) + 7
    ORDER BY dl.m DESC, d.id LIMIT 1), i) AS held
  FROM unnest($1::uuid[]) i
), latest AS (
  SELECT src.shown, src.held, max(h.as_of_date) AS d FROM src JOIN holding_snapshots h ON h.account_id = src.held GROUP BY src.shown, src.held
  -- Emptied since (everything sold and the money moved out): sources then send no positions at all, so the last ones
  -- on record aren't held any more.
  HAVING NOT coalesce((SELECT abs(b.balance_cents) < 100 AND b.as_of_date > max(h.as_of_date) FROM balance_snapshots b
    WHERE b.account_id = src.shown ORDER BY b.as_of_date DESC LIMIT 1), false)
), cur AS (
  -- When the copy shown doesn't know a position's cost (SimpleFIN sends none for Fidelity), another copy of the
  -- same account can: the same security and share count, latest first. Only the cost comes from it.
  SELECT l.shown, h.security_id, h.as_of_date, h.quantity, h.price_cents, h.market_value_cents,
    coalesce(h.cost_basis_cents, (
      SELECT d.cost_basis_cents FROM holding_snapshots d JOIN accounts da ON da.id = d.account_id
      WHERE (da.duplicate_of = l.shown OR da.id = l.shown) AND da.id <> l.held AND d.security_id = h.security_id
        AND d.cost_basis_cents IS NOT NULL AND abs(d.quantity - h.quantity) < 0.0001
      ORDER BY d.as_of_date DESC LIMIT 1
    )) AS cost_basis_cents
  FROM holding_snapshots h JOIN latest l ON l.held = h.account_id AND l.d = h.as_of_date
)";

/// Money each account holds that isn't invested (cash and money market positions), when there is any.
pub async fn cash(db: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, i64>> {
    let rows: Vec<(Uuid, i64)> = sqlx::query_as(&format!(
        "{CURRENT} SELECT cur.shown, sum(cur.market_value_cents)::bigint FROM cur JOIN securities s ON s.id = cur.security_id
         WHERE s.security_type = 'cash' GROUP BY cur.shown HAVING sum(cur.market_value_cents) > 0"
    ))
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Current holdings (each account's latest date), combined by security across
/// accounts, with each one's value at start when known.
pub async fn holdings(db: &mut PgConnection, ids: &[Uuid], start: NaiveDate) -> sqlx::Result<Vec<Holding>> {
    holdings_on(db, ids, start, None).await
}

/// The same as they were on a day (None: now).
pub async fn holdings_on(db: &mut PgConnection, ids: &[Uuid], start: NaiveDate, day: Option<NaiveDate>) -> sqlx::Result<Vec<Holding>> {
    let current = match day {
        // The tables as they were: these names stand for the real ones in the rest of the query.
        Some(d) => CURRENT.replacen(
            "WITH src",
            &format!(
                "WITH holding_snapshots AS (SELECT * FROM holding_snapshots WHERE as_of_date <= DATE '{d}'),
                 balance_snapshots AS (SELECT * FROM balance_snapshots WHERE as_of_date <= DATE '{d}'), src"
            ),
            1,
        ),
        None => CURRENT.to_string(),
    };
    if ids.is_empty() {
        return Ok(vec![]);
    }
    type Row = (i64, Option<String>, String, String, Decimal, Option<i64>, i64, Option<i64>, Option<bool>, Option<i64>, Vec<String>, NaiveDate, bool, bool, bool);
    // No source gave a cost: the purchases themselves may tell.
    let unknown: Vec<cost::Position> = sqlx::query_as(&format!(
        "{current} SELECT cur.shown, cur.security_id, s.symbol, s.name, cur.quantity::float8 AS quantity FROM cur JOIN securities s ON s.id = cur.security_id
         WHERE cur.cost_basis_cents IS NULL AND s.security_type <> 'cash' AND coalesce(s.symbol, '') NOT LIKE 'CUR:%'"
    ))
    .bind(ids)
    .fetch_all(&mut *db)
    .await?;
    let worked = cost::work_out(db, &unknown, day).await?;
    let rows: Vec<Row> = sqlx::query_as(
        &format!("{current}, worked AS (
          SELECT * FROM unnest($3::uuid[], $4::bigint[], $5::bigint[], $6::boolean[], $7::boolean[]) AS w(shown, security_id, cost, deposits, typed)
        ), start_day AS (
          SELECT src.shown, src.held, max(h.as_of_date) AS d FROM src JOIN holding_snapshots h ON h.account_id = src.held
          WHERE h.as_of_date <= $2 GROUP BY src.shown, src.held
        ), st AS (
          SELECT h.security_id, sum(h.market_value_cents)::bigint AS v FROM holding_snapshots h
          JOIN start_day s ON s.held = h.account_id AND s.d = h.as_of_date GROUP BY h.security_id
        )
        SELECT s.id, s.symbol, s.name, s.security_type, sum(cur.quantity), max(cur.price_cents),
          sum(cur.market_value_cents)::bigint, sum(coalesce(cur.cost_basis_cents, w.cost))::bigint, bool_and(coalesce(cur.cost_basis_cents, w.cost) IS NOT NULL),
          -- No change to report if any account holding it now wasn't recorded at the start.
          CASE WHEN bool_and(cur.shown IN (SELECT shown FROM start_day)) THEN st.v END, array_agg(DISTINCT coalesce(a.display_name, a.source_name)), min(cur.as_of_date),
          bool_or(w.cost IS NOT NULL), bool_or(coalesce(w.deposits, false)), bool_or(coalesce(w.typed, false))
        FROM cur JOIN securities s ON s.id = cur.security_id JOIN accounts a ON a.id = cur.shown
        LEFT JOIN st ON st.security_id = s.id
        LEFT JOIN worked w ON w.shown = cur.shown AND w.security_id = cur.security_id
        GROUP BY s.id, s.symbol, s.name, s.security_type, st.v
        ORDER BY sum(cur.market_value_cents) DESC"),
    )
    .bind(ids)
    .bind(start)
    .bind(worked.iter().map(|w| w.0).collect::<Vec<_>>())
    .bind(worked.iter().map(|w| w.1).collect::<Vec<_>>())
    .bind(worked.iter().map(|w| w.2.cents).collect::<Vec<_>>())
    .bind(worked.iter().map(|w| w.2.includes_deposits).collect::<Vec<_>>())
    .bind(worked.iter().map(|w| w.3).collect::<Vec<_>>())
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Holding {
            security_id: r.0,
            name: super::names::display(r.1.as_deref(), &r.2, &r.3),
            symbol: super::names::ticker(r.1),
            security_type: r.3,
            quantity: quantities::format(&r.4),
            price_cents: r.5,
            value_cents: r.6,
            cost_basis_cents: if r.8 == Some(true) { r.7 } else { None },
            start_value_cents: r.9,
            accounts: r.10,
            as_of_date: r.11,
            cost_from: match (r.8, r.12, r.13, r.14) {
                (Some(true), _, true, _) => Some("deposits"),
                (Some(true), _, _, true) => Some("yours"),
                (Some(true), true, _, _) => Some("purchases"),
                _ => None,
            },
        })
        .collect())
}
