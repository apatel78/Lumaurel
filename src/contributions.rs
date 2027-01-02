//! What went into your 401(k)s, IRAs and HSAs for a tax year, against the IRS limit all of one sort share.
//!
//! No bank says which deposits are contributions, so it's worked out from each one's text and what it was paired with. One
//! that could be either isn't counted until you say. A total you typed stands for everything up to its date.
//! Kept apart from `investments::report::moves`, where money rolled over from another account is rightly money in.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Days, NaiveDate, Utc, Weekday};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::settings;
use crate::providers::http::Http;

// ---- Limits -------------------------------------------------------------------------

/// The IRS limits by year, in dollars, made by script/update-limits.mjs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub as_of: NaiveDate,
    pub years: BTreeMap<i32, YearLimits>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct YearLimits {
    /// All of a person's IRAs together. The IRS says it in November, months apart from the HSA's, so either can be missing.
    pub ira: Option<i64>,
    /// More from the year you turn 50.
    pub ira_catch_up: Option<i64>,
    pub hsa_self: Option<i64>,
    pub hsa_family: Option<i64>,
    /// More from the year you turn 55.
    pub hsa_catch_up: Option<i64>,
    /// Your own part of all 401(k)s and the like together, not your employer's.
    pub k401: Option<i64>,
    /// More from the year you turn 50.
    pub k401_catch_up: Option<i64>,
    /// Instead of that in the years you turn 60 to 63.
    pub k401_catch_up_60: Option<i64>,
    /// The most pay a plan can count for a match.
    pub k401_pay: Option<i64>,
    /// Who earned more than this from the employer the year before puts the extra from 50 in as Roth.
    pub k401_roth_over: Option<i64>,
}

static BUILT_IN: LazyLock<Limits> = LazyLock::new(|| read(include_str!("limits.json")).expect("src/limits.json"));
/// The same file as it is now, so a new year's limits arrive without updating the app.
const LATEST: &str = "https://raw.githubusercontent.com/apatel78/Lumaurel/main/src/limits.json";
const KEPT: &str = "limits_catalog";

fn read(text: &str) -> Option<Limits> {
    let l: Limits = serde_json::from_str(text).ok()?;
    let fine = !l.years.is_empty()
        && l.years.iter().all(|(y, v)| {
            (2020..2100).contains(y)
                && [v.ira, v.hsa_self, v.hsa_family, v.k401].iter().flatten().all(|d| (1_000..100_000).contains(d))
                && [v.ira_catch_up, v.hsa_catch_up, v.k401_catch_up, v.k401_catch_up_60].iter().flatten().all(|d| (0..30_000).contains(d))
                && v.k401_pay.is_none_or(|d| (100_000..2_000_000).contains(&d))
        });
    fine.then_some(l)
}

/// The limits this version came with, without asking for newer ones.
pub fn built_in() -> &'static Limits {
    &BUILT_IN
}

pub async fn limits(db: &mut PgConnection, http: &dyn Http, now: DateTime<Utc>) -> sqlx::Result<Limits> {
    let have = crate::published::latest(db, http, now, LATEST, KEPT, read).await?;
    Ok(have.filter(|l| l.as_of > BUILT_IN.as_of).unwrap_or_else(|| BUILT_IN.clone()))
}

/// The last day to put money in for a year: April 15 of the next, or the next working day in Washington (Emancipation Day
/// is April 16, kept on the Friday or Monday beside it when it's a weekend).
pub fn deadline(year: i32) -> NaiveDate {
    let april = |d| NaiveDate::from_ymd_opt(year + 1, 4, d).expect("a day in April");
    let holiday = match april(16).weekday() {
        Weekday::Sat => april(15),
        Weekday::Sun => april(17),
        _ => april(16),
    };
    let mut d = april(15);
    while matches!(d.weekday(), Weekday::Sat | Weekday::Sun) || d == holiday {
        d = d + Days::new(1);
    }
    d
}

/// The tax years a deposit on this day can be for, its own first.
pub fn years_for(date: NaiveDate) -> Vec<i32> {
    let y = date.year();
    if date <= deadline(y - 1) { vec![y, y - 1] } else { vec![y] }
}

// ---- Your settings ------------------------------------------------------------------

const PREFS: &str = "contributions";

/// Under 50 with self-only HSA coverage until you say otherwise.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Prefs {
    pub birth_year: Option<i32>,
    #[serde(default)]
    pub years: BTreeMap<i32, YearPrefs>,
    /// What you last typed in the 401(k) calculator.
    pub plan: Option<Plan>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Plan {
    pub pay_cents: Option<i64>,
    /// "weekly", "biweekly", "semimonthly" or "monthly".
    pub paid: String,
    /// They add the first number's percent of what you put in, up to the second's percent of your pay; then the next pair.
    /// None: you don't know. Empty: no match.
    pub tiers: Option<Vec<(f64, f64)>>,
    /// The percent of your pay they add whatever you put in.
    pub auto: Option<f64>,
    /// Your employer makes up a missed match after the year. None: you don't know.
    pub true_up: Option<bool>,
    /// The percent of pay to front-load at.
    pub front: Option<f64>,
    /// A percent of your own to see what it does.
    pub mine: Option<f64>,
    pub next_payday: Option<NaiveDate>,
}

impl Plan {
    pub fn fine(&self) -> bool {
        self.pay_cents.is_none_or(|c| (0..=10_000_000_000).contains(&c))
            && ["weekly", "biweekly", "semimonthly", "monthly"].contains(&self.paid.as_str())
            && self.tiers.iter().flatten().all(|(rate, of)| (0.0..=1000.0).contains(rate) && (0.0..=100.0).contains(of))
            && self.tiers.as_ref().is_none_or(|t| t.len() <= 2)
            && [self.front, self.mine, self.auto].iter().flatten().all(|f| (0.0..=100.0).contains(f))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct YearPrefs {
    /// Kept for later years too, until changed.
    pub hsa_family: Option<bool>,
    /// Your own limits instead of the usual ones, for that year only.
    pub ira_cents: Option<i64>,
    /// Lower for Roth IRAs alone (your income reduces it).
    pub roth_cents: Option<i64>,
    pub hsa_cents: Option<i64>,
    pub k401_cents: Option<i64>,
}

impl Prefs {
    pub async fn load(db: &mut PgConnection) -> sqlx::Result<Prefs> {
        Ok(settings::get(db, PREFS).await?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
    }
    pub async fn save(&self, db: &mut PgConnection) -> sqlx::Result<()> {
        settings::set(db, PREFS, &serde_json::json!(self)).await
    }
    pub fn family(&self, year: i32) -> bool {
        self.years.range(..=year).rev().find_map(|(_, y)| y.hsa_family).or_else(|| self.years.values().find_map(|y| y.hsa_family)).unwrap_or(false)
    }
}

// ---- Accounts -----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Ira,
    Hsa,
    /// 401(k)s and what shares their limit: 403(b)s, the TSP.
    K401,
}

impl Family {
    pub fn account_type(self) -> &'static str {
        if self == Family::Hsa { "hsa" } else { "retirement" }
    }
    pub fn kinds(self) -> &'static [&'static str] {
        match self {
            Family::Ira => &["roth", "traditional", "other"],
            Family::Hsa => &["hsa", "hsa_invest", "other"],
            Family::K401 => &["k401", "other"],
        }
    }
    /// The last day to put money in for a year. A 401(k) takes it from your pay, so only until December 31.
    pub fn deadline(self, year: i32) -> NaiveDate {
        if self == Family::K401 { NaiveDate::from_ymd_opt(year, 12, 31).expect("a last day") } else { deadline(year) }
    }
    /// The tax years a deposit on this day can be for, its own first. December's last paycheck can reach a 401(k) in January.
    pub fn years_for(self, date: NaiveDate) -> Vec<i32> {
        match self {
            Family::K401 if date.month() == 1 => vec![date.year(), date.year() - 1],
            Family::K401 => vec![date.year()],
            _ => years_for(date),
        }
    }
    fn counts(self, kind: &str) -> bool {
        kind != "other" && self.kinds().contains(&kind)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Acct {
    pub id: Uuid,
    pub name: String,
    pub institution: String,
    /// "roth", "traditional", "hsa", "hsa_invest" (its money comes from the HSA's cash side) "k401" or "other" (not counted).
    pub kind: String,
    /// You chose the kind.
    pub chosen: bool,
    /// Its first transaction here.
    pub since: Option<NaiveDate>,
    /// Your own part of each deposit into a 401(k); the rest is your employer's. Empty: you haven't said.
    pub own_shares: Vec<Share>,
    #[serde(skip)]
    pub closed_on: Option<NaiveDate>,
}

/// Your part of the deposits from a day on (or of all of them), in hundredths of a percent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Share {
    pub from: Option<NaiveDate>,
    pub share: i64,
}

impl Acct {
    fn share_on(&self, date: NaiveDate) -> Option<i64> {
        self.own_shares.iter().rev().find(|s| s.from.is_none_or(|f| f <= date)).map(|s| s.share)
    }
}

/// From that day on it's shared this way; before it, as it was. No day: always this way.
pub async fn set_share(db: &mut PgConnection, account: Uuid, share: Option<Share>) -> sqlx::Result<()> {
    let had: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT own_shares FROM accounts WHERE account_type = 'retirement' AND (id = $1 OR duplicate_of = $1) AND own_shares IS NOT NULL ORDER BY id <> $1 LIMIT 1 FOR UPDATE",
    )
    .bind(account)
    .fetch_optional(&mut *db)
    .await?;
    let shares = share.map(|new| {
        let mut all: Vec<Share> = had.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        all.retain(|s| new.from.is_some() && s.from < new.from);
        // The first is for everything before it too.
        all.push(Share { from: new.from.filter(|_| !all.is_empty()), ..new });
        serde_json::json!(all)
    });
    sqlx::query("UPDATE accounts SET own_shares = $2 WHERE account_type = 'retirement' AND (id = $1 OR duplicate_of = $1)").bind(account).bind(shares).execute(db).await?;
    Ok(())
}

fn guess_kind(family: Family, name: &str, subtype: Option<&str>) -> &'static str {
    static NOT_HSA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(FSA|HRA|flexible|reimbursement)\b").unwrap());
    static PLAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(40[13] ?\(?[akb]\)?|457|SEP|SIMPLE|SARSEP|pension|TSP|inherited|beneficiary)\b").unwrap());
    // They share a 401(k)'s limit; a 457 has its own, and a pension or SEP isn't paid in from your own limit.
    static K401: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\b40[13] ?\(?[kb]\b|\bTSP\b|\bthrift savings\b)").unwrap());
    static ROTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\broth\b").unwrap());
    static IRA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(IRA|individual retirement|rollover)\b").unwrap());
    let sub = subtype.unwrap_or("");
    let says = |re: &Regex| re.is_match(name) || re.is_match(sub);
    match family {
        Family::Hsa if says(&NOT_HSA) => "other",
        Family::Hsa => "hsa",
        Family::K401 if says(&K401) => "k401",
        Family::K401 => "other",
        Family::Ira if says(&PLAN) || says(&K401) => "other",
        Family::Ira if says(&ROTH) => "roth",
        Family::Ira if says(&IRA) => "traditional",
        Family::Ira => "other",
    }
}

/// Every account of that sort you can see, closed ones too: what went in before still counts.
pub async fn accounts(db: &mut PgConnection, family: Family) -> sqlx::Result<Vec<Acct>> {
    static INVESTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(brokerage|invest(ment|ments|ed|ing)?)\b").unwrap());
    let rows: Vec<(Uuid, String, String, String, Option<String>, Option<String>, Option<NaiveDate>, Option<NaiveDate>, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT a.id, coalesce(a.display_name, a.source_name), a.institution, a.source_name,
           coalesce(a.extra->>'subtype', (SELECT d.extra->>'subtype' FROM accounts d WHERE d.duplicate_of = a.id AND d.extra->>'subtype' IS NOT NULL LIMIT 1)),
           -- What was set on its other copy counts, so changing which copy is shown loses nothing.
           coalesce(a.tax_kind, (SELECT d.tax_kind FROM accounts d WHERE d.duplicate_of = a.id AND d.tax_kind IS NOT NULL LIMIT 1)),
           (SELECT min(t.posted_date) FROM transactions t WHERE t.account_id = a.id), a.closed_on,
           coalesce(a.own_shares, (SELECT d.own_shares FROM accounts d WHERE d.duplicate_of = a.id AND d.own_shares IS NOT NULL LIMIT 1))
         FROM accounts a WHERE a.account_type = $1 AND NOT a.hidden AND NOT a.pending_import ORDER BY a.display_order, a.created_at",
    )
    .bind(family.account_type())
    .fetch_all(db)
    .await?;
    let mut out: Vec<Acct> = rows
        .into_iter()
        .map(|(id, name, institution, source, subtype, set, since, closed_on, shares)| {
            let kind = match set.as_deref() {
                // Chosen as one of the other sort's.
                Some(k) => if family.kinds().contains(&k) { k } else { "other" }.to_string(),
                None => guess_kind(family, &format!("{name} {source}"), subtype.as_deref()).into(),
            };
            Acct { id, name, institution, kind, chosen: set.is_some(), since, own_shares: shares.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(), closed_on }
        })
        .collect();
    // An HSA often comes as two accounts, cash and investments. The same deposit then shows in both, or arrives in the
    // second from the first.
    if out.iter().any(|a| a.kind == "hsa" && !INVESTS.is_match(&a.name)) {
        for a in out.iter_mut().filter(|a| a.kind == "hsa" && !a.chosen && INVESTS.is_match(&a.name)) {
            a.kind = "hsa_invest".into();
        }
    }
    Ok(out)
}

// ---- Deposits -----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Guess {
    Counts,
    /// Money in that isn't a contribution, and why.
    Not(&'static str),
    Ask,
    /// Growth, trades and the like: not worth listing.
    Ignore,
}

const FROM_EMPLOYER: &str = "From your employer";

/// What a deposit's own text and pairing say. `pair`: the type of the account it came from.
fn judge(family: Family, text: &str, kind: &str, category: &str, subtype: &str, by_hand: bool, pair: Option<&str>) -> Guess {
    static MATCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bMATCH(ING)?\b").unwrap());
    static EMPLOYER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(EMPLOYER|PAYROLL)\b").unwrap());
    static GROWTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(DIVIDEND|INTEREST|REINVEST|\bBUY\b|BOUGHT|\bSELL\b|\bSOLD\b|\bSALE\b|\bFEES?\b|REBATE|REFUND|REDEMPTION|REDEEM|SWEEP|CORE ACCOUNT|\bFDIC\b|REVERSAL|CAPITAL GAIN)").unwrap()
    });
    static MOVED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(ROLL ?-?OVER|TRUSTEE|CUSTODIAN|\bCUST\b|\bDTCC?\b|\bACATS?\b|\bRESIDUAL\b|CONVERSION|CONVERT|RECHARACTERI|TRANSFER OF ASSETS|\bTOA\b|\bSHARES OF\b)").unwrap());
    static PUT_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(CONTRIB|PAYROLL|EMPLOYER|DEPOSIT|\bACH\b|\bEFT\b|\bWIRE\b|\bCHECKING\b)").unwrap());
    static MAYBE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(TRANSFER|JOURNAL|MONEYLINK|MONEYLINE|\bMOVED?\b)").unwrap());
    if kind == "refund" {
        return Guess::Ignore;
    }
    if family == Family::K401 && kind != "refund" {
        static FROM_THEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(MATCH(ING)?|(EMPLOYER|COMPANY|ER|SAFE HARBOR|NON-?ELECTIVE|PROFIT SHARING) .*(CONTRIB|MATCH|DEPOSIT)|PROFIT SHARING)").unwrap());
        static ROLLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(ROLL ?-?OVER|CONVERSION|CONVERT|\bLOAN\b)").unwrap());
        static YOURS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(CONTRIB|DEFERRAL|PAYROLL|SALARY REDUCTION)").unwrap());
        if ROLLED.is_match(text) {
            return Guess::Not("Rollover or loan");
        }
        if FROM_THEM.is_match(text) {
            return Guess::Not(FROM_EMPLOYER);
        }
        // Before the words for growth: a fund's own name can have one in it ("Dividend Growth Fund - contribution").
        if (YOURS.is_match(text) || subtype == "contribution") && !text.to_uppercase().contains("REVERSAL") && pair.is_none() {
            return Guess::Counts;
        }
    }
    if MATCH.is_match(text) && !EMPLOYER.is_match(text) {
        return Guess::Not("Match");
    }
    if matches!(category, "interest" | "dividends") || matches!(subtype, "dividend" | "interest") || GROWTH.is_match(text) {
        return Guess::Ignore;
    }
    if MOVED.is_match(text) {
        return Guess::Not("Rollover or transfer");
    }
    match pair {
        Some("retirement" | "hsa") => return Guess::Not("From another account of yours"),
        Some(_) => return Guess::Counts,
        None => {}
    }
    if PUT_IN.is_match(text) || matches!(subtype, "contribution" | "deposit") || (by_hand && matches!(kind, "transfer" | "investment" | "income")) {
        Guess::Counts
    } else if kind == "transfer" || MAYBE.is_match(text) {
        Guess::Ask
    } else {
        Guess::Ignore
    }
}

/// The year the text says it's for, when a deposit on that day can be for it; else the year it was made.
fn guess_year(family: Family, text: &str, date: NaiveDate) -> i32 {
    static PRIOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(PRIOR|PREVIOUS|LAST) (TAX )?(YEAR|YR|CONTRIB)").unwrap());
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:CONTRIB\w*\D{0,20}|(?:TAX YEAR|FOR) )(20\d\d)\b|\b(20\d\d) (?:TAX YEAR |IRA |HSA |ROTH )*CONTRIB").unwrap());
    let can = family.years_for(date);
    let said = if PRIOR.is_match(text) { Some(date.year() - 1) } else { NAMED.captures(text).and_then(|c| c.get(1).or(c.get(2))).and_then(|m| m.as_str().parse().ok()) };
    said.filter(|y| can.contains(y)).unwrap_or(date.year())
}

#[derive(Debug, Clone, Serialize)]
pub struct Deposit {
    pub id: Uuid,
    pub date: NaiveDate,
    pub text: String,
    pub account_id: Uuid,
    pub account: String,
    pub cents: i64,
    /// The part of it that counts: a 401(k) deposit can have your employer's money in it.
    pub own_cents: i64,
    /// It's in a 401(k), so it can be split with your employer.
    pub splits: bool,
    /// You split this one yourself, instead of the account's way.
    pub split: bool,
    /// The tax year it counts for; None: not counted.
    pub year: Option<i32>,
    /// The ones it can be for.
    pub years: Vec<i32>,
    /// You said so.
    pub chosen: bool,
    pub why: Option<&'static str>,
    /// It could be a contribution or not: you're asked.
    pub ask: bool,
    /// Growth or a trade: only listed on its own page.
    #[serde(skip)]
    pub ignored: bool,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    account_id: Uuid,
    date: NaiveDate,
    cents: i64,
    text: String,
    title: Option<String>,
    kind: String,
    category: Option<String>,
    subtype: Option<String>,
    by_hand: bool,
    pair: Option<String>,
    chosen: Option<i16>,
    own: Option<i64>,
}

/// A move between two accounts can take a few days to arrive.
const MOVE_DAYS: i64 = 5;

/// Money into these accounts between two days, judged.
async fn deposits(db: &mut PgConnection, family: Family, accts: &[Acct], from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<Deposit>> {
    let ids: Vec<Uuid> = accts.iter().map(|a| a.id).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT t.id, t.account_id, t.posted_date AS date, t.amount_cents AS cents, t.description_raw AS text, t.display_name AS title, t.kind, c.key AS category,
           coalesce(t.raw->>'subtype', '') AS subtype, t.source_txn_id LIKE 'by-hand:%' AS by_hand, t.contribution_year AS chosen, t.contribution_own_cents AS own,
           (SELECT pa.account_type FROM transactions p JOIN accounts pa ON pa.id = p.account_id
            WHERE p.transfer_group_id = t.transfer_group_id AND p.id <> t.id AND p.account_id <> t.account_id
              -- Not its double in another copy of the account: a move leaves one and arrives in the other.
              AND sign(p.amount_cents) <> sign(t.amount_cents) LIMIT 1) AS pair
         FROM transactions t LEFT JOIN categories c ON c.id = t.category_id
         WHERE t.account_id = ANY($1) AND NOT t.pending AND t.amount_cents <> 0 AND t.posted_date BETWEEN $2 AND $3
         ORDER BY t.posted_date, t.id",
    )
    .bind(&ids)
    .bind(from - Days::new(MOVE_DAYS as u64))
    .bind(to + Days::new(MOVE_DAYS as u64))
    .fetch_all(db)
    .await?;
    let of: HashMap<Uuid, &Acct> = accts.iter().map(|a| (a.id, a)).collect();
    let mut gone: HashSet<Uuid> = HashSet::new();
    let mut seen: Vec<(&str, NaiveDate, i64, Uuid)> = vec![];
    let mut out = vec![];
    for r in rows.iter().filter(|r| r.cents > 0) {
        let a = of[&r.account_id];
        let mut g = judge(family, &r.text, &r.kind, r.category.as_deref().unwrap_or(""), r.subtype.as_deref().unwrap_or(""), r.by_hand, r.pair.as_deref());
        if matches!(g, Guess::Counts | Guess::Ask) {
            // The same amount left another of these accounts within a few days.
            let left = rows.iter().find(|o| {
                o.cents == -r.cents && o.account_id != r.account_id && !gone.contains(&o.id) && (o.date - r.date).num_days().abs() <= MOVE_DAYS && !(family == Family::Hsa && matches!(o.kind.as_str(), "expense" | "refund"))
            });
            if let Some(o) = left {
                gone.insert(o.id);
                g = Guess::Not("From another account of yours");
            } else if a.kind == "hsa_invest" {
                g = Guess::Not("Moved to investments");
            } else if family.counts(&a.kind) && r.chosen.is_none() {
                // Both sides of one HSA can list the same deposit.
                if family == Family::Hsa && seen.iter().any(|s| *s == (a.institution.as_str(), r.date, r.cents, s.3) && s.3 != a.id) {
                    g = Guess::Ask;
                }
                seen.push((&a.institution, r.date, r.cents, a.id));
            }
        }
        if r.date < from || r.date > to {
            continue;
        }
        let years = family.years_for(r.date);
        let chosen = r.chosen.map(i32::from).filter(|y| *y == 0 || years.contains(y));
        let on = family.counts(&a.kind);
        let year = match chosen {
            Some(y) => (y != 0).then_some(y),
            None => (g == Guess::Counts && on).then(|| guess_year(family, &r.text, r.date)),
        };
        out.push(Deposit {
            id: r.id,
            date: r.date,
            text: r.title.clone().unwrap_or_else(|| crate::categorize::casing::describe(&r.text, true)),
            account_id: r.account_id,
            account: a.name.clone(),
            cents: r.cents,
            own_cents: match (family, r.own) {
                (Family::K401, Some(own)) => own.min(r.cents),
                (Family::K401, None) => (r.cents * a.share_on(r.date).unwrap_or(10_000) + 5_000) / 10_000,
                _ => r.cents,
            },
            splits: family == Family::K401,
            split: family == Family::K401 && r.own.is_some(),
            year,
            years,
            chosen: chosen.is_some(),
            why: match (chosen, g) {
                (Some(0), _) => Some("Not a contribution"),
                (None, Guess::Not(why)) => Some(why),
                _ => None,
            },
            ask: chosen.is_none() && g == Guess::Ask && on,
            ignored: chosen.is_none() && (g == Guess::Ignore || !on),
        });
    }
    Ok(out)
}

/// One deposit, for its own page. None when it isn't money into a 401(k), IRA or HSA.
pub async fn deposit(db: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Deposit>> {
    let found: Option<(String, NaiveDate)> =
        sqlx::query_as("SELECT a.account_type, t.posted_date FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE t.id = $1 AND t.amount_cents > 0").bind(id).fetch_optional(&mut *db).await?;
    let Some((account_type, date)) = found else { return Ok(None) };
    let families: &[Family] = match account_type.as_str() {
        "retirement" => &[Family::Ira, Family::K401],
        "hsa" => &[Family::Hsa],
        _ => return Ok(None),
    };
    for &family in families {
        let accts = accounts(&mut *db, family).await?;
        let all = deposits(&mut *db, family, &accts, date, date).await?;
        if let Some(d) = all.into_iter().find(|d| d.id == id && accts.iter().any(|a| a.id == d.account_id && a.kind != "other")) {
            return Ok(Some(d));
        }
    }
    Ok(None)
}

// ---- The year -----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Typed {
    pub id: i64,
    #[serde(skip)]
    pub account_id: Option<Uuid>,
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub kind: String,
    pub cents: i64,
    pub employer_cents: Option<i64>,
    pub as_of: NaiveDate,
}

#[derive(Debug, Serialize)]
pub struct Line {
    /// None: an account that isn't linked.
    pub account_id: Option<Uuid>,
    pub name: String,
    pub institution: String,
    pub kind: String,
    pub cents: i64,
    /// What your employer put in besides, into a 401(k).
    pub employer_cents: i64,
    pub typed: Option<Typed>,
    pub since: Option<NaiveDate>,
    /// Nothing is missing from the start of the year.
    pub complete: bool,
    /// A 401(k) whose deposits may have your employer's money in them: you're asked.
    pub whose: bool,
    /// How they're shared now, and since when if it changed.
    pub own_share: Option<Share>,
    pub deposits: Vec<Deposit>,
}

#[derive(Debug, Serialize)]
pub struct Sent {
    /// The transactions it left in, to dismiss.
    pub ids: Vec<Uuid>,
    pub cents: i64,
    pub last: NaiveDate,
    pub from: String,
}

#[derive(Debug, Serialize)]
pub struct Year {
    pub year: i32,
    pub deadline: NaiveDate,
    /// It can still be added to.
    pub open: bool,
    /// None: the IRS hasn't said, or this copy hasn't heard.
    pub limit_cents: Option<i64>,
    /// The limit before one of your own.
    pub usual_cents: Option<i64>,
    pub catch_up: bool,
    pub family: bool,
    pub roth_limit_cents: Option<i64>,
    pub roth_cents: i64,
    pub total_cents: i64,
    /// What your employer put into your 401(k)s, as far as the deposits here show.
    pub employer_cents: i64,
    /// An account's history starts partway through the year, or something is waiting for your answer.
    pub at_least: bool,
    pub lines: Vec<Line>,
    pub ask: Vec<Deposit>,
    pub not_counted: Vec<Deposit>,
    /// Contributions that left one of your accounts for one that isn't linked, not yet in a total you typed.
    pub sent: Option<Sent>,
}

pub async fn year(db: &mut PgConnection, family: Family, year: i32, today: NaiveDate, limits: &Limits, prefs: &Prefs) -> sqlx::Result<Year> {
    let (jan1, last) = (NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or(today), family.deadline(year));
    let accts = accounts(&mut *db, family).await?;
    let found = deposits(&mut *db, family, &accts, jan1, if family == Family::K401 { last + Days::new(31) } else { last }).await?;
    let mut typed: Vec<Typed> = sqlx::query_as(
        // One typed on a second copy of an account belongs to the copy that's shown.
        "SELECT t.id, coalesce(a.duplicate_of, a.id) AS account_id, coalesce(a.display_name, a.source_name, t.name) AS name, t.kind, t.cents, t.employer_cents, t.as_of
         FROM contribution_totals t LEFT JOIN accounts a ON a.id = t.account_id WHERE t.year = $1 AND t.kind = ANY($2) ORDER BY t.as_of DESC, t.id",
    )
    .bind(year as i16)
    .bind(family.kinds())
    .fetch_all(&mut *db)
    .await?;
    let mut lines = vec![];
    let mut covered: HashSet<Uuid> = HashSet::new();
    // What your employer put into an account: typed, and what the deposits after it show.
    let employer = |account: Uuid, t: Option<&Typed>| {
        let said = t.and_then(|t| Some((t.employer_cents?, t.as_of)));
        let shown = found.iter().filter(|d| d.splits && d.account_id == account && said.is_none_or(|(_, to)| d.date > to)).map(|d| match d.why {
            _ if d.year == Some(year) => d.cents - d.own_cents,
            Some(FROM_EMPLOYER) if d.date.year() == year => d.cents,
            _ => 0,
        });
        said.map_or(0, |(cents, _)| cents) + shown.sum::<i64>()
    };
    for a in accts.iter().filter(|a| family.counts(&a.kind) && a.kind != "hsa_invest") {
        let mine = typed.iter().position(|t| t.account_id == Some(a.id)).map(|i| typed.remove(i));
        // An older one from its other copy.
        typed.retain(|t| t.account_id != Some(a.id));
        if let Some(t) = &mine {
            covered.extend(found.iter().filter(|d| d.account_id == a.id && d.date <= t.as_of).map(|d| d.id));
        }
        let deposits: Vec<Deposit> = found.iter().filter(|d| d.account_id == a.id && d.year == Some(year) && !covered.contains(&d.id)).cloned().collect();
        let cents = mine.as_ref().map_or(0, |t| t.cents) + deposits.iter().map(|d| d.own_cents).sum::<i64>();
        if cents == 0 && mine.is_none() && a.closed_on.is_some_and(|c| c < jan1) {
            continue;
        }
        let complete = mine.is_some() || a.since.is_some_and(|d| d <= jan1 + Days::new(6));
        lines.push(Line { account_id: Some(a.id), name: a.name.clone(), institution: a.institution.clone(), kind: a.kind.clone(), cents, employer_cents: employer(a.id, mine.as_ref()), typed: mine, since: a.since, complete, whose: family == Family::K401 && a.own_shares.is_empty() && deposits.iter().any(|d| !d.split), own_share: a.own_shares.last().cloned(), deposits });
    }
    // Deposits you counted yourself in an account that otherwise isn't.
    let shown: HashSet<Uuid> = lines.iter().filter_map(|l: &Line| l.account_id).collect();
    for a in accts.iter().filter(|a| !shown.contains(&a.id)) {
        let deposits: Vec<Deposit> = found.iter().filter(|d| d.account_id == a.id && d.chosen && d.year == Some(year)).cloned().collect();
        if a.kind != "other" && !deposits.is_empty() {
            lines.push(Line { account_id: Some(a.id), name: a.name.clone(), institution: a.institution.clone(), kind: "hsa".into(), cents: deposits.iter().map(|d| d.cents).sum(), employer_cents: 0, typed: None, since: a.since, complete: true, whose: false, own_share: None, deposits });
        }
    }
    // Totals whose account is linked but hidden, or counted as something else now, aren't shown: you chose that.
    for t in typed.into_iter().filter(|t| t.account_id.is_none()) {
        lines.push(Line { account_id: None, name: t.name.clone(), institution: String::new(), kind: t.kind.clone(), cents: t.cents, employer_cents: t.employer_cents.unwrap_or(0), since: None, complete: true, whose: false, own_share: None, deposits: vec![], typed: Some(t) });
    }
    let open = |d: &&Deposit| !covered.contains(&d.id);
    let ask: Vec<Deposit> = found.iter().filter(open).filter(|d| d.ask && d.years.contains(&year) && (d.date.year() == year || today.year() > year)).cloned().collect();
    let not_counted: Vec<Deposit> = found.iter().filter(open).filter(|d| d.year.is_none() && !d.ask && !d.ignored && d.date.year() == year).cloned().collect();
    let sent = if family == Family::K401 { None } else { sent(&mut *db, family, year, &found, lines.iter().filter(|l| l.account_id.is_none()).filter_map(|l| l.typed.as_ref()).map(|t| t.as_of).max()).await? };

    let l = limits.years.get(&year);
    let is_family = prefs.family(year);
    let own = prefs.years.get(&year);
    let age = prefs.birth_year.map(|b| year - b);
    let (usual, catch_up, own_limit) = match family {
        Family::Ira => (l.and_then(|l| Some((l.ira?, l.ira_catch_up?))), age.is_some_and(|a| a >= 50), own.and_then(|o| o.ira_cents)),
        Family::Hsa => (l.and_then(|l| Some((if is_family { l.hsa_family? } else { l.hsa_self? }, l.hsa_catch_up?))), age.is_some_and(|a| a >= 55), own.and_then(|o| o.hsa_cents)),
        Family::K401 => {
            let more = if age.is_some_and(|a| (60..=63).contains(&a)) { l.and_then(|l| l.k401_catch_up_60) } else { l.and_then(|l| l.k401_catch_up) };
            (l.and_then(|l| Some((l.k401?, more?))), age.is_some_and(|a| a >= 50), own.and_then(|o| o.k401_cents))
        }
    };
    let usual_cents = usual.map(|(base, more)| (base + if catch_up { more } else { 0 }) * 100);
    Ok(Year {
        year,
        deadline: last,
        open: today <= last,
        limit_cents: own_limit.or(usual_cents),
        usual_cents,
        catch_up,
        family: is_family,
        roth_limit_cents: own.and_then(|o| o.roth_cents).filter(|_| family == Family::Ira),
        roth_cents: lines.iter().filter(|l| l.kind == "roth").map(|l| l.cents).sum(),
        employer_cents: lines.iter().map(|l| l.employer_cents).sum(),
        total_cents: lines.iter().map(|l| l.cents).sum(),
        at_least: !ask.is_empty() || sent.is_some() || lines.iter().any(|l| !l.complete),
        lines,
        ask,
        not_counted,
        sent,
    })
}

/// The limit on your own 401(k) money for a year and the most pay a match counts, for the calculator. Until the IRS has said,
/// the last ones it did, and `guess` is true.
pub fn k401_limit(limits: &Limits, prefs: &Prefs, year: i32) -> Option<serde_json::Value> {
    let (from, l) = limits.years.range(..=year).rev().find(|(_, l)| l.k401.is_some())?;
    let age = prefs.birth_year.map_or(0, |b| year - b);
    let more = match age {
        60..=63 => l.k401_catch_up_60,
        50.. => l.k401_catch_up,
        _ => None,
    };
    let own = prefs.years.get(&year).and_then(|y| y.k401_cents);
    let roth_over = limits.years.range(..=year).rev().find_map(|(_, l)| l.k401_roth_over);
    let pay = limits.years.range(..=year).rev().find_map(|(_, l)| l.k401_pay);
    Some(serde_json::json!({ "year": year, "limit_cents": own.unwrap_or((l.k401? + more.unwrap_or(0)) * 100), "pay_cap_cents": pay.map(|p| p * 100), "catch_up_cents": more.filter(|_| own.is_none()).unwrap_or(0) * 100, "roth_over_cents": roth_over.map(|p| p * 100), "guess": *from != year && own.is_none() }))
}

/// Contributions a brokerage says it sent on ("TRANSFERRED TO ... CURRENT CONTRIBUTION") that didn't arrive in a linked account.
async fn sent(db: &mut PgConnection, family: Family, year: i32, found: &[Deposit], typed_to: Option<NaiveDate>) -> sqlx::Result<Option<Sent>> {
    let rows: Vec<(Uuid, NaiveDate, i64, String, String)> = sqlx::query_as(
        r"SELECT t.id, t.posted_date, -t.amount_cents, t.description_raw, coalesce(a.display_name, a.source_name) FROM transactions t JOIN accounts a ON a.id = t.account_id
          WHERE NOT a.hidden AND a.account_type NOT IN ('retirement', 'hsa') AND NOT t.pending AND t.contribution_year IS DISTINCT FROM 0 AND t.amount_cents < 0 AND t.posted_date BETWEEN $1 AND $2
            AND t.description_raw ~* '\m(CURRENT|PRIOR|IRA|ROTH|HSA)( YEAR| YR| IRA)? CONTRIB' AND (t.description_raw ~* '\mHSA\M') = $3 ORDER BY 2, 1",
    )
    .bind(NaiveDate::from_ymd_opt(year, 1, 1))
    .bind(deadline(year))
    .bind(family == Family::Hsa)
    .fetch_all(db)
    .await?;
    let mut used: HashSet<Uuid> = HashSet::new();
    let mut out: Option<Sent> = None;
    for (id, date, cents, text, from) in rows {
        if let Some(d) = found.iter().find(|d| d.cents == cents && (d.date - date).num_days().abs() <= MOVE_DAYS && !used.contains(&d.id)) {
            used.insert(d.id);
            continue;
        }
        if guess_year(family, &text, date) != year || typed_to.is_some_and(|t| date <= t) {
            continue;
        }
        let s = out.get_or_insert(Sent { ids: vec![], cents: 0, last: date, from: from.clone() });
        s.ids.push(id);
        (s.cents, s.last) = (s.cents + cents, date);
    }
    Ok(out)
}

/// The years there's something to show for, newest first; always the last one too.
pub async fn years(db: &mut PgConnection, family: Family, today: NaiveDate) -> sqlx::Result<Vec<i32>> {
    let first: Option<i32> = sqlx::query_scalar(
        "SELECT least((SELECT min(extract(year FROM t.posted_date))::int FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE a.account_type = $1 AND NOT a.hidden),
                      (SELECT min(year)::int FROM contribution_totals WHERE kind = ANY($2)))",
    )
    .bind(family.account_type())
    .bind(family.kinds())
    .fetch_one(db)
    .await?;
    let y = today.year();
    Ok((first.unwrap_or(y).clamp(y - 20, y - 1)..=y).rev().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn the_deadline_skips_weekends_and_the_holiday() {
        for (year, d) in [(2021, "2022-04-18"), (2022, "2023-04-18"), (2024, "2025-04-15"), (2025, "2026-04-15"), (2026, "2027-04-15"), (2027, "2028-04-18")] {
            assert_eq!(deadline(year), day(d), "{year}");
        }
        assert_eq!(years_for(day("2027-04-15")), [2027, 2026]);
        assert_eq!(years_for(day("2027-04-16")), [2027]);
    }

    #[test]
    fn tells_accounts_apart() {
        for (family, name, sub, kind) in [
            (Family::Ira, "Roth IRA", None, "roth"),
            (Family::Ira, "Retirement", Some("roth"), "roth"),
            (Family::Ira, "Traditional IRA", Some("ira"), "traditional"),
            (Family::Ira, "Rollover IRA", None, "traditional"),
            (Family::Ira, "Roth 401(k)", Some("roth 401k"), "other"),
            (Family::Ira, "ACME 401K", None, "other"),
            (Family::Ira, "SEP IRA", None, "other"),
            (Family::K401, "ACME 401K", None, "k401"),
            (Family::K401, "Roth 401(k)", None, "k401"),
            (Family::K401, "Retirement", Some("403b"), "k401"),
            (Family::K401, "Roth IRA", None, "other"),
            (Family::K401, "Pension", None, "other"),
            (Family::Hsa, "Health Savings", None, "hsa"),
            (Family::Hsa, "Limited Purpose FSA", None, "other"),
        ] {
            assert_eq!(guess_kind(family, name, sub), kind, "{name}");
        }
    }

    #[test]
    fn tells_contributions_from_other_money_in() {
        let j = |t: &str| judge(Family::Ira, t, "investment", "", "", false, None);
        for t in ["ACH deposit of $500.00 into Roth IRA", "EMPLOYER CONTRIBUTION", "01/15/2026 Payroll Deduction", "Employer match", "CASH CONTRIBUTION CURRENT YEAR"] {
            assert_eq!(j(t), Guess::Counts, "{t}");
        }
        for t in ["Interest on Contribution (IRA Match)", "Completed incoming transfer of $900.00 from Example DTCC 0001", "Completed incoming residual transfer from EXAMPLE CUSTODIAN", "ROLLOVER CONTRIBUTION", "ROTH CONVERSION"] {
            assert!(matches!(j(t), Guess::Not(_)), "{t}");
        }
        for t in ["DIVIDEND RECEIVED", "VANGUARD S&P 500 ETF", "INTEREST EARNED", "REDEMPTION FROM CORE ACCOUNT"] {
            assert_eq!(j(t), Guess::Ignore, "{t}");
        }
        assert_eq!(j("Transfer in"), Guess::Ask);
        assert_eq!(judge(Family::Ira, "Transfer in", "transfer", "", "", false, Some("checking")), Guess::Counts);
        assert!(matches!(judge(Family::Ira, "contribution", "transfer", "", "", false, Some("retirement")), Guess::Not(_)));
        // Plaid calls the match a contribution too.
        assert!(matches!(judge(Family::Ira, "Interest on Contribution (IRA Match) - INTEREST", "interest", "interest", "contribution", false, None), Guess::Not(_)));
    }

    #[test]
    fn tells_your_401k_money_from_the_rest() {
        let j = |t: &str| judge(Family::K401, t, "transfer", "", "", false, None);
        for t in ["contribution", "DIVIDEND GROWTH FUND - contribution", "EMPLOYEE DEFERRAL", "STATE STREET TRUSTEE FUND - contribution", "Payroll contribution"] {
            assert_eq!(j(t), Guess::Counts, "{t}");
        }
        for t in ["EMPLOYER MATCH", "COMPANY MATCH CONTRIBUTION", "Employer contribution", "Safe harbor match", "ROLLOVER CONTRIBUTION", "LOAN REPAYMENT"] {
            assert!(matches!(j(t), Guess::Not(_)), "{t}");
        }
        assert_eq!(j("DIVIDEND RECEIVED"), Guess::Ignore);
        assert_eq!(Family::K401.years_for(day("2027-01-04")), [2027, 2026]);
        assert_eq!(Family::K401.years_for(day("2027-02-04")), [2027]);
        assert_eq!(guess_year(Family::K401, "contribution", day("2027-01-04")), 2027);
    }

    #[test]
    fn reads_the_year_a_deposit_is_for() {
        assert_eq!(guess_year(Family::Ira, "PRIOR YEAR CONTRIBUTION", day("2027-02-01")), 2026);
        assert_eq!(guess_year(Family::Ira, "PRIOR YEAR CONTRIBUTION", day("2027-06-01")), 2027);
        assert_eq!(guess_year(Family::Ira, "CONTRIBUTION FOR 2026", day("2027-02-01")), 2026);
        assert_eq!(guess_year(Family::Ira, "2026 Roth contribution", day("2027-02-01")), 2026);
        assert_eq!(guess_year(Family::Ira, "12/31/2026 Payroll Deduction", day("2027-01-02")), 2027);
        assert_eq!(guess_year(Family::Ira, "Contribution", day("2027-02-01")), 2027);
    }
}
