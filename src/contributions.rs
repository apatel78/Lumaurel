//! What went into your IRAs and HSAs for a tax year, against the IRS limit all of them share.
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
                && [v.ira, v.hsa_self, v.hsa_family].iter().flatten().all(|d| (1_000..100_000).contains(d))
                && [v.ira_catch_up, v.hsa_catch_up].iter().flatten().all(|d| (0..20_000).contains(d))
        });
    fine.then_some(l)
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
}

impl Family {
    pub fn account_type(self) -> &'static str {
        if self == Family::Ira { "retirement" } else { "hsa" }
    }
    pub fn kinds(self) -> &'static [&'static str] {
        if self == Family::Ira { &["roth", "traditional", "other"] } else { &["hsa", "hsa_invest", "other"] }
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
    /// "roth", "traditional", "hsa", "hsa_invest" (its money comes from the HSA's cash side) or "other" (not counted).
    pub kind: String,
    /// You chose the kind.
    pub chosen: bool,
    /// Its first transaction here.
    pub since: Option<NaiveDate>,
    #[serde(skip)]
    pub closed_on: Option<NaiveDate>,
}

fn guess_kind(family: Family, name: &str, subtype: Option<&str>) -> &'static str {
    static NOT_HSA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(FSA|HRA|flexible|reimbursement)\b").unwrap());
    static PLAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(40[13] ?\(?[akb]\)?|457|SEP|SIMPLE|SARSEP|pension|TSP|inherited|beneficiary)\b").unwrap());
    static ROTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\broth\b").unwrap());
    static IRA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(IRA|individual retirement|rollover)\b").unwrap());
    let sub = subtype.unwrap_or("");
    let says = |re: &Regex| re.is_match(name) || re.is_match(sub);
    match family {
        Family::Hsa if says(&NOT_HSA) => "other",
        Family::Hsa => "hsa",
        Family::Ira if says(&PLAN) => "other",
        Family::Ira if says(&ROTH) => "roth",
        Family::Ira if says(&IRA) => "traditional",
        Family::Ira => "other",
    }
}

/// Every account of that sort you can see, closed ones too: what went in before still counts.
pub async fn accounts(db: &mut PgConnection, family: Family) -> sqlx::Result<Vec<Acct>> {
    static INVESTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(brokerage|invest(ment|ments|ed|ing)?)\b").unwrap());
    let rows: Vec<(Uuid, String, String, String, Option<String>, Option<String>, Option<NaiveDate>, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT a.id, coalesce(a.display_name, a.source_name), a.institution, a.source_name,
           coalesce(a.extra->>'subtype', (SELECT d.extra->>'subtype' FROM accounts d WHERE d.duplicate_of = a.id AND d.extra->>'subtype' IS NOT NULL LIMIT 1)),
           -- What was set on its other copy counts, so changing which copy is shown loses nothing.
           coalesce(a.tax_kind, (SELECT d.tax_kind FROM accounts d WHERE d.duplicate_of = a.id AND d.tax_kind IS NOT NULL LIMIT 1)),
           (SELECT min(t.posted_date) FROM transactions t WHERE t.account_id = a.id), a.closed_on
         FROM accounts a WHERE a.account_type = $1 AND NOT a.hidden AND NOT a.pending_import ORDER BY a.display_order, a.created_at",
    )
    .bind(family.account_type())
    .fetch_all(db)
    .await?;
    let mut out: Vec<Acct> = rows
        .into_iter()
        .map(|(id, name, institution, source, subtype, set, since, closed_on)| {
            let kind = set.clone().filter(|k| family.kinds().contains(&k.as_str())).unwrap_or_else(|| guess_kind(family, &format!("{name} {source}"), subtype.as_deref()).into());
            Acct { id, name, institution, kind, chosen: set.is_some(), since, closed_on }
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

/// What a deposit's own text and pairing say. `pair`: the type of the account it came from.
fn judge(text: &str, kind: &str, category: &str, subtype: &str, by_hand: bool, pair: Option<&str>) -> Guess {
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
fn guess_year(text: &str, date: NaiveDate) -> i32 {
    static PRIOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(PRIOR|PREVIOUS|LAST) (TAX )?(YEAR|YR|CONTRIB)").unwrap());
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:CONTRIB\w*\D{0,20}|(?:TAX YEAR|FOR) )(20\d\d)\b|\b(20\d\d) (?:TAX YEAR |IRA |HSA |ROTH )*CONTRIB").unwrap());
    let can = years_for(date);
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
}

/// A move between two accounts can take a few days to arrive.
const MOVE_DAYS: i64 = 5;

/// Money into these accounts between two days, judged.
async fn deposits(db: &mut PgConnection, family: Family, accts: &[Acct], from: NaiveDate, to: NaiveDate) -> sqlx::Result<Vec<Deposit>> {
    let ids: Vec<Uuid> = accts.iter().map(|a| a.id).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT t.id, t.account_id, t.posted_date AS date, t.amount_cents AS cents, t.description_raw AS text, t.display_name AS title, t.kind, c.key AS category,
           coalesce(t.raw->>'subtype', '') AS subtype, t.source_txn_id LIKE 'by-hand:%' AS by_hand, t.contribution_year AS chosen,
           (SELECT pa.account_type FROM transactions p JOIN accounts pa ON pa.id = p.account_id
            WHERE p.transfer_group_id = t.transfer_group_id AND p.id <> t.id AND p.account_id <> t.account_id LIMIT 1) AS pair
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
        let mut g = judge(&r.text, &r.kind, r.category.as_deref().unwrap_or(""), r.subtype.as_deref().unwrap_or(""), r.by_hand, r.pair.as_deref());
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
        let years = years_for(r.date);
        let chosen = r.chosen.map(i32::from).filter(|y| *y == 0 || years.contains(y));
        let on = family.counts(&a.kind);
        let year = match chosen {
            Some(y) => (y != 0).then_some(y),
            None => (g == Guess::Counts && on).then(|| guess_year(&r.text, r.date)),
        };
        out.push(Deposit {
            id: r.id,
            date: r.date,
            text: r.title.clone().unwrap_or_else(|| crate::categorize::casing::describe(&r.text, true)),
            account_id: r.account_id,
            account: a.name.clone(),
            cents: r.cents,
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

/// One deposit, for its own page. None when it isn't money into an IRA or HSA.
pub async fn deposit(db: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Deposit>> {
    let found: Option<(String, NaiveDate)> =
        sqlx::query_as("SELECT a.account_type, t.posted_date FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE t.id = $1 AND t.amount_cents > 0").bind(id).fetch_optional(&mut *db).await?;
    let Some((account_type, date)) = found else { return Ok(None) };
    let family = match account_type.as_str() {
        "retirement" => Family::Ira,
        "hsa" => Family::Hsa,
        _ => return Ok(None),
    };
    let accts = accounts(&mut *db, family).await?;
    let all = deposits(db, family, &accts, date, date).await?;
    Ok(all.into_iter().find(|d| d.id == id && accts.iter().any(|a| a.id == d.account_id && a.kind != "other")))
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
    pub typed: Option<Typed>,
    pub since: Option<NaiveDate>,
    /// Nothing is missing from the start of the year.
    pub complete: bool,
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
    /// An account's history starts partway through the year, or something is waiting for your answer.
    pub at_least: bool,
    pub lines: Vec<Line>,
    pub ask: Vec<Deposit>,
    pub not_counted: Vec<Deposit>,
    /// Contributions that left one of your accounts for one that isn't linked, not yet in a total you typed.
    pub sent: Option<Sent>,
}

pub async fn year(db: &mut PgConnection, family: Family, year: i32, today: NaiveDate, limits: &Limits, prefs: &Prefs) -> sqlx::Result<Year> {
    let (jan1, last) = (NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or(today), deadline(year));
    let accts = accounts(&mut *db, family).await?;
    let found = deposits(&mut *db, family, &accts, jan1, last).await?;
    let mut typed: Vec<Typed> = sqlx::query_as(
        // One typed on a second copy of an account belongs to the copy that's shown.
        "SELECT t.id, coalesce(a.duplicate_of, a.id) AS account_id, coalesce(a.display_name, a.source_name, t.name) AS name, t.kind, t.cents, t.as_of
         FROM contribution_totals t LEFT JOIN accounts a ON a.id = t.account_id WHERE t.year = $1 AND t.kind = ANY($2) ORDER BY t.as_of DESC, t.id",
    )
    .bind(year as i16)
    .bind(family.kinds())
    .fetch_all(&mut *db)
    .await?;
    let mut lines = vec![];
    let mut covered: HashSet<Uuid> = HashSet::new();
    for a in accts.iter().filter(|a| family.counts(&a.kind) && a.kind != "hsa_invest") {
        let mine = typed.iter().position(|t| t.account_id == Some(a.id)).map(|i| typed.remove(i));
        // An older one from its other copy.
        typed.retain(|t| t.account_id != Some(a.id));
        if let Some(t) = &mine {
            covered.extend(found.iter().filter(|d| d.account_id == a.id && d.date <= t.as_of).map(|d| d.id));
        }
        let deposits: Vec<Deposit> = found.iter().filter(|d| d.account_id == a.id && d.year == Some(year) && !covered.contains(&d.id)).cloned().collect();
        let cents = mine.as_ref().map_or(0, |t| t.cents) + deposits.iter().map(|d| d.cents).sum::<i64>();
        if cents == 0 && mine.is_none() && a.closed_on.is_some_and(|c| c < jan1) {
            continue;
        }
        let complete = mine.is_some() || a.since.is_some_and(|d| d <= jan1 + Days::new(6));
        lines.push(Line { account_id: Some(a.id), name: a.name.clone(), institution: a.institution.clone(), kind: a.kind.clone(), cents, typed: mine, since: a.since, complete, deposits });
    }
    // Deposits you counted yourself in an account that otherwise isn't.
    let shown: HashSet<Uuid> = lines.iter().filter_map(|l: &Line| l.account_id).collect();
    for a in accts.iter().filter(|a| !shown.contains(&a.id)) {
        let deposits: Vec<Deposit> = found.iter().filter(|d| d.account_id == a.id && d.chosen && d.year == Some(year)).cloned().collect();
        if a.kind != "other" && !deposits.is_empty() {
            lines.push(Line { account_id: Some(a.id), name: a.name.clone(), institution: a.institution.clone(), kind: "hsa".into(), cents: deposits.iter().map(|d| d.cents).sum(), typed: None, since: a.since, complete: true, deposits });
        }
    }
    // Totals whose account is linked but hidden, or counted as something else now, aren't shown: you chose that.
    for t in typed.into_iter().filter(|t| t.account_id.is_none()) {
        lines.push(Line { account_id: None, name: t.name.clone(), institution: String::new(), kind: t.kind.clone(), cents: t.cents, since: None, complete: true, deposits: vec![], typed: Some(t) });
    }
    let open = |d: &&Deposit| !covered.contains(&d.id);
    let ask: Vec<Deposit> = found.iter().filter(open).filter(|d| d.ask && d.years.contains(&year) && (d.date.year() == year || today.year() > year)).cloned().collect();
    let not_counted: Vec<Deposit> = found.iter().filter(open).filter(|d| d.year.is_none() && !d.ask && !d.ignored && d.date.year() == year).cloned().collect();
    let sent = sent(&mut *db, family, year, &found, lines.iter().filter(|l| l.account_id.is_none()).filter_map(|l| l.typed.as_ref()).map(|t| t.as_of).max()).await?;

    let l = limits.years.get(&year);
    let is_family = prefs.family(year);
    let own = prefs.years.get(&year);
    let age = prefs.birth_year.map(|b| year - b);
    let (usual, catch_up, own_limit) = match family {
        Family::Ira => (l.and_then(|l| Some((l.ira?, l.ira_catch_up?))), age.is_some_and(|a| a >= 50), own.and_then(|o| o.ira_cents)),
        Family::Hsa => (l.and_then(|l| Some((if is_family { l.hsa_family? } else { l.hsa_self? }, l.hsa_catch_up?))), age.is_some_and(|a| a >= 55), own.and_then(|o| o.hsa_cents)),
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
        total_cents: lines.iter().map(|l| l.cents).sum(),
        at_least: !ask.is_empty() || sent.is_some() || lines.iter().any(|l| !l.complete),
        lines,
        ask,
        not_counted,
        sent,
    })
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
        if guess_year(&text, date) != year || typed_to.is_some_and(|t| date <= t) {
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
            (Family::Hsa, "Health Savings", None, "hsa"),
            (Family::Hsa, "Limited Purpose FSA", None, "other"),
        ] {
            assert_eq!(guess_kind(family, name, sub), kind, "{name}");
        }
    }

    #[test]
    fn tells_contributions_from_other_money_in() {
        let j = |t: &str| judge(t, "investment", "", "", false, None);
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
        assert_eq!(judge("Transfer in", "transfer", "", "", false, Some("checking")), Guess::Counts);
        assert!(matches!(judge("contribution", "transfer", "", "", false, Some("retirement")), Guess::Not(_)));
        // Plaid calls the match a contribution too.
        assert!(matches!(judge("Interest on Contribution (IRA Match) - INTEREST", "interest", "interest", "contribution", false, None), Guess::Not(_)));
    }

    #[test]
    fn reads_the_year_a_deposit_is_for() {
        assert_eq!(guess_year("PRIOR YEAR CONTRIBUTION", day("2027-02-01")), 2026);
        assert_eq!(guess_year("PRIOR YEAR CONTRIBUTION", day("2027-06-01")), 2027);
        assert_eq!(guess_year("CONTRIBUTION FOR 2026", day("2027-02-01")), 2026);
        assert_eq!(guess_year("2026 Roth contribution", day("2027-02-01")), 2026);
        assert_eq!(guess_year("12/31/2026 Payroll Deduction", day("2027-01-02")), 2027);
        assert_eq!(guess_year("Contribution", day("2027-02-01")), 2027);
    }
}
