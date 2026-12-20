//! A stand-in for SimpleFIN Bridge, used by tests and by `lumaurel demo-data`.
//! It answers the claim POST with an access URL and the /accounts GET with a
//! repeatable set of accounts, transactions and holdings, honouring the
//! start-date / end-date / balances-only / pending query parameters.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{Datelike, Duration as Days, NaiveDate, TimeZone};
use chrono_tz::Tz;
use serde_json::{json, Value};

use crate::providers::http::{Http, Response};
use crate::providers::ProviderError;

pub const ACCESS_URL: &str = "https://user:pass@bridge.example.test/simplefin";
pub const CLAIM_URL: &str = "https://bridge.example.test/simplefin/claim/demo";

pub fn setup_token() -> String {
    STANDARD.encode(CLAIM_URL)
}

const CARD_MERCHANTS: [(&str, i64, i64); 15] = [
    ("TST* BLUE BOTTLE COFFEE", 450, 900),
    ("STARBUCKS STORE 0421", 400, 850),
    ("CHIPOTLE 2231", 1100, 1800),
    ("WHOLEFDS MKT 10234", 3500, 14_000),
    ("TRADER JOE S #552", 2500, 9000),
    ("UBER *TRIP", 1200, 4200),
    ("SHELL OIL 57442", 3000, 6500),
    ("AMAZON MKTPLACE PMTS", 1500, 8000),
    ("NETFLIX.COM", 1549, 1549),
    ("SPOTIFY USA", 1199, 1199),
    ("TARGET 00012345", 2000, 9000),
    ("CVS/PHARMACY #1234", 800, 3500),
    ("DOORDASH*SWEETGREEN", 1800, 3200),
    ("AMC THEATRES 0123", 1500, 3800),
    ("DELTA AIR LINES", 18_000, 42_000),
];

const ORG_NAMES: [(&str, &str); 9] = [
    ("chase-1", "Chase"),
    ("wf-1", "Wealthfront"),
    ("marcus-1", "Marcus"),
    ("discover-1", "Discover"),
    ("capone-1", "Capital One"),
    ("usbank-1", "U.S. Bank"),
    ("rh-1", "Robinhood"),
    ("fid-1", "Fidelity"),
    ("vg-1", "Vanguard"),
];

/// A small deterministic random source (SplitMix64), so every run builds the same bank.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// An integer in lo..=hi.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
    fn float(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The sample trips: name, month and first day, and how many days after that they end.
/// They're on fixed calendar dates, so they don't move as the demo moves forward.
pub const TRIPS: [(&str, u32, u32, i64); 2] = [("Austin long weekend", 11, 6, 4), ("New York visit", 8, 21, 3)];

/// The first day of the latest such trip that had ended by `today`.
pub fn trip_start(today: NaiveDate, month: u32, day: u32, length: i64) -> NaiveDate {
    let on = |year| NaiveDate::from_ymd_opt(year, month, day).expect("a real date");
    let this_year = on(today.year());
    if this_year + Days::days(length) <= today { this_year } else { on(today.year() - 1) }
}

pub struct FakeSimpleFin {
    accounts: Vec<Value>,
    txns: HashMap<String, Vec<Value>>,
}

fn dollars(cents: i64) -> String {
    format!("{}{}.{:02}", if cents < 0 { "-" } else { "" }, cents.abs() / 100, cents.abs() % 100)
}

impl FakeSimpleFin {
    pub fn new(today: NaiveDate, days: i64, tz: Tz) -> Self {
        let mut f = FakeSimpleFin { accounts: vec![], txns: HashMap::new() };
        f.build(today, days, tz, 7);
        f
    }

    fn build(&mut self, today: NaiveDate, days: i64, tz: Tz, seed: u64) {
        let epoch = |d: NaiveDate| tz.from_local_datetime(&d.and_hms_opt(12, 0, 0).unwrap()).earliest().unwrap().timestamp();
        // Ids come from the date, text and amount (not a running count), so loading
        // the demo again on a later day doesn't create duplicates.
        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut txn = |d: NaiveDate, cents: i64, desc: &str, pending: bool| {
            let key = format!("T{}-{}-{cents}", d.format("%Y%m%d"), desc.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>());
            let n = seen.entry(key.clone()).or_default();
            *n += 1;
            let id = if *n == 1 { key } else { format!("{key}-{n}") };
            json!({ "id": id, "posted": if pending { 0 } else { epoch(d) }, "transacted_at": epoch(d),
                    "amount": dollars(cents), "description": desc, "pending": pending })
        };
        let start = today - Days::days(days);
        let mut checking = vec![];
        let card_keys = ["discover", "capone", "usbank", "rhcard"];
        let mut cards: HashMap<&str, Vec<Value>> = card_keys.iter().map(|k| (*k, vec![])).collect();
        let mut savings = vec![];
        let mut fidelity_txns = vec![];
        let mut d = start;
        while d <= today {
            // Seeded by the date, so a given day has the same charges whenever it's built.
            let mut rng = Rng((seed << 32) ^ d.num_days_from_ce() as u64);
            // Paycheck on the 1st and 15th, rent on the 1st, utilities monthly.
            if d.day() == 1 || d.day() == 15 {
                checking.push(txn(d, 312_540, "ACME CORP PAYROLL PPD ID 1234", false));
            }
            if d.day() == 1 {
                checking.push(txn(d, -185_000, "RENT PAYMENT ZELLE", false));
            }
            if d.day() == 8 {
                let c = rng.range(7000, 14_000);
                checking.push(txn(d, -c, "CON EDISON PAYMENT", false));
            }
            if d.day() == 12 {
                checking.push(txn(d, -6500, "VERIZON WIRELESS", false));
            }
            if d.day() == 16 {
                checking.push(txn(d, -50_000, "WEALTHFRONT EDI TRANSFER", false));
                savings.push(txn(d, 50_000, "TRANSFER FROM CHASE CHECKING", false));
            }
            if d.month() == 11 && d.day() == 3 {
                fidelity_txns.push(txn(d, 100_000, "ELECTRONIC FUNDS TRANSFER RCVD", false));
            }
            for _ in 0..rng.range(0, 2) {
                let (name, lo, hi) = CARD_MERCHANTS[rng.range(0, CARD_MERCHANTS.len() as i64 - 1) as usize];
                if name.starts_with("DELTA") && rng.float() > 0.05 {
                    continue;
                }
                let key = card_keys[rng.range(0, 3) as usize];
                // Drawn for every charge, so a day's numbers don't change once it isn't recent.
                let pending = rng.float() < 0.5 && d > today - Days::days(2);
                let amount = rng.range(lo, hi);
                cards.get_mut(key).unwrap().push(txn(d, -amount, name, pending));
            }
            if d.day() == 20 {
                for k in card_keys {
                    let paid = rng.range(40_000, 120_000);
                    cards.get_mut(k).unwrap().push(txn(d, paid, "PAYMENT THANK YOU", false));
                    checking.push(txn(d, -paid, &format!("{} CREDIT CRD AUTOPAY", k.to_uppercase()), false));
                }
            }
            if d.day() == 28 {
                let c = rng.range(9000, 13_000);
                savings.push(txn(d, c, "INTEREST PAYMENT", false));
            }
            d += Days::days(1);
        }
        // Two trips worth grouping: a long weekend in Austin and a New York visit.
        let charges: [&[(i64, i64, &str)]; 2] = [
            &[
                (0, -38_640, "DELTA AIR LINES 0062"),
                (2, -61_212, "HOTEL ZAZA AUSTIN"),
                (2, -2_480, "LYFT *RIDE SAT 4PM"),
                (3, -7_315, "FRANKLIN BARBECUE"),
                (3, -4_650, "ROSE ROOM AUSTIN"),
                (4, -2_120, "LYFT *RIDE SUN 11AM"),
                (4, -3_890, "SOUTH CONGRESS BOOKS"),
            ],
            &[
                (0, -27_420, "JETBLUE AIRWAYS"),
                (1, -1_300, "MTA*NYCT PAYGO"),
                (2, -9_860, "JOE'S PIZZA BROADWAY"),
                (2, -14_500, "MET MUSEUM ADMISSION"),
                (3, -11_240, "KATZ'S DELICATESSEN"),
            ],
        ];
        for ((_, month, day, length), trip) in TRIPS.into_iter().zip(charges) {
            // Every time it happened within the history, so an older one never disappears early.
            let mut first = trip_start(today, month, day, length);
            while first >= start {
                for (after, cents, desc) in trip {
                    cards.get_mut("discover").unwrap().push(txn(first + Days::days(*after), *cents, desc, false));
                }
                first = first.with_year(first.year() - 1).expect("a real date");
            }
        }
        let holding = |id: &str, symbol: Option<&str>, desc: &str, shares: f64, price: f64, cost: f64| {
            json!({ "id": id, "symbol": symbol, "description": desc, "shares": shares.to_string(),
                    "market_value": format!("{:.2}", shares * price), "cost_basis": format!("{cost:.2}"), "currency": "USD" })
        };
        let list: Vec<(&str, &str, &str, i64, Vec<Value>, Option<Vec<Value>>, Option<i64>)> = vec![
            ("ACT-chase-chk", "chase-1", "Chase Checking", 843_211, checking, None, Some(843_211)),
            ("ACT-wf-cash", "wf-1", "Wealthfront Cash Account", 2_412_005, savings, None, None),
            ("ACT-marcus-hysa", "marcus-1", "Marcus High Yield Savings", 1_550_000, vec![], None, None),
            ("ACT-discover", "discover-1", "Discover it Card", -184_233, cards.remove("discover").unwrap(), None, None),
            ("ACT-capone", "capone-1", "Capital One Venture Card", -92_110, cards.remove("capone").unwrap(), None, None),
            ("ACT-usbank", "usbank-1", "U.S. Bank Visa Card", -40_550, cards.remove("usbank").unwrap(), None, None),
            ("ACT-rhcard", "rh-1", "Robinhood Credit Card", -61_870, cards.remove("rhcard").unwrap(), None, None),
            (
                "ACT-rh-inv",
                "rh-1",
                "Robinhood Individual",
                0,
                vec![],
                Some(vec![
                    holding("H-rh-1", Some("AAPL"), "Apple Inc", 25.0, 232.10, 4100.0),
                    holding("H-rh-2", Some("NVDA"), "NVIDIA Corp", 40.0, 141.50, 3200.0),
                    holding("H-rh-3", Some("BTC"), "Bitcoin", 0.0521, 91_000.0, 2600.0),
                ]),
                None,
            ),
            (
                "ACT-fidelity",
                "fid-1",
                "Fidelity Brokerage",
                0,
                fidelity_txns,
                Some(vec![
                    holding("H-fid-1", Some("VTI"), "Vanguard Total Stock Market ETF", 33.5, 295.60, 7600.0),
                    holding("H-fid-2", Some("VXUS"), "Vanguard Total Intl Stock ETF", 120.0, 63.40, 6900.0),
                    holding("H-fid-3", None, "Cash & Cash Investments", 1.0, 1240.55, 1240.55),
                ]),
                None,
            ),
            (
                "ACT-vg-401k",
                "vg-1",
                "Vanguard 401(k)",
                0,
                vec![],
                Some(vec![holding("H-vg-1", Some("VFIAX"), "Vanguard 500 Index Admiral", 63.12, 612.40, 31_000.0)]),
                None,
            ),
        ];
        for (id, conn, name, balance, txns, holdings, available) in list {
            // Investment balances equal their holdings.
            let balance = match &holdings {
                Some(h) => format!("{:.2}", h.iter().map(|x| x["market_value"].as_str().unwrap().parse::<f64>().unwrap()).sum::<f64>()),
                None => dollars(balance),
            };
            let mut a = json!({ "id": id, "conn_id": conn, "name": name, "currency": "USD", "balance": balance, "balance-date": epoch(today) });
            if let Some(av) = available {
                a["available-balance"] = json!(dollars(av));
            }
            if let Some(h) = holdings {
                a["holdings"] = json!(h);
            }
            self.txns.insert(id.to_string(), txns);
            self.accounts.push(a);
        }
    }

    fn payload(&self, start: i64, finish: i64, balances_only: bool, pending: bool) -> Value {
        let accounts: Vec<Value> = self
            .accounts
            .iter()
            .map(|a| {
                let mut out = a.clone();
                if !balances_only {
                    let txns: Vec<&Value> = self.txns[a["id"].as_str().unwrap()]
                        .iter()
                        .filter(|t| {
                            let posted = t["posted"].as_i64().unwrap();
                            let at = if posted == 0 { t["transacted_at"].as_i64().unwrap() } else { posted };
                            at >= start && at < finish && (pending || !t["pending"].as_bool().unwrap())
                        })
                        .collect();
                    out["transactions"] = json!(txns);
                }
                out
            })
            .collect();
        let mut conns: Vec<&str> = self.accounts.iter().map(|a| a["conn_id"].as_str().unwrap()).collect();
        conns.dedup();
        let connections: Vec<Value> = conns
            .iter()
            .map(|c| {
                let org = ORG_NAMES.iter().find(|(k, _)| k == c).map(|(_, v)| *v).unwrap_or("Bank");
                json!({ "conn_id": c, "name": c.split('-').next().unwrap_or(""), "org_name": org })
            })
            .collect();
        json!({ "errlist": [], "connections": connections, "accounts": accounts })
    }
}

#[async_trait::async_trait]
impl Http for FakeSimpleFin {
    async fn call(&self, method: &str, url: &str, headers: Vec<(String, String)>, _body: Option<String>, _timeout: Duration) -> Result<Response, ProviderError> {
        if method == "POST" && url == CLAIM_URL {
            return Ok(Response { status: 200, body: ACCESS_URL.into() });
        }
        let Ok(u) = url::Url::parse(url) else { return Ok(Response { status: 404, body: String::new() }) };
        if !u.path().ends_with("/accounts") {
            return Ok(Response { status: 404, body: String::new() });
        }
        let expected = format!("Basic {}", STANDARD.encode("user:pass"));
        if !headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("authorization") && *v == expected) {
            return Ok(Response { status: 403, body: String::new() });
        }
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        let start = q.get("start-date").and_then(|v| v.parse().ok()).unwrap_or(0);
        let finish = q.get("end-date").and_then(|v| v.parse().ok()).unwrap_or(i64::MAX);
        let body = self.payload(start, finish, q.get("balances-only").map(String::as_str) == Some("1"), q.get("pending").map(String::as_str) == Some("1"));
        Ok(Response { status: 200, body: body.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every posted charge dated between `from` and `to`.
    fn between(today: NaiveDate, from: NaiveDate, to: NaiveDate) -> Vec<String> {
        let bank = FakeSimpleFin::new(today, 420, chrono_tz::UTC);
        let noon = |d: NaiveDate| d.and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp();
        let mut out: Vec<String> = bank
            .txns
            .iter()
            .flat_map(|(account, txns)| txns.iter().map(move |t| (account, t)))
            .filter(|(_, t)| (noon(from)..=noon(to)).contains(&t["transacted_at"].as_i64().unwrap()))
            .map(|(account, t)| format!("{account} {} {}", t["id"], t["amount"]))
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_date_has_the_same_charges_whenever_it_is_built() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let (now, later) = (day(2026, 12, 13), day(2027, 2, 14));
        let (from, to) = (day(2026, 2, 1), now);
        assert_eq!(between(now, from, to), between(later, from, to));
    }
}
