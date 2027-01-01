//! The list on Settings → Connections: one row per bank, whichever services bring it in, with what it needs from you.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use chrono_tz::Tz;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use uuid::Uuid;

use crate::models::{provider_label, STALE_DAYS};
use crate::sync::dedupe::same_institution;
use crate::ui;
use crate::util::pluralize;
use crate::web::coverage::{self, AccountCoverage, AccountFacts, Check, Watched};

/// One stored connection: SimpleFIN (every bank behind it), or one Plaid sign-in.
#[derive(Clone, Debug)]
pub struct Link {
    pub id: Uuid,
    pub plaid: bool,
    /// "SimpleFIN", or the bank a Plaid sign-in is for.
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub last_success: Option<DateTime<Utc>>,
    pub messages: Vec<Note>,
    pub paused_until: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub code: String,
    pub text: String,
    pub institution: Option<String>,
}

impl Note {
    fn error(&self) -> bool {
        self.code.starts_with("error")
    }
    pub fn no_answer(&self) -> bool {
        ["error.network", "error.invalid_response"].contains(&self.code.as_str())
    }
    fn wants_permission(&self) -> bool {
        self.code == "plaid.no_investments" && (self.text.contains("ADDITIONAL_CONSENT_REQUIRED") || self.text.contains("needs your permission"))
    }
}

impl Link {
    pub fn service(&self) -> &'static str {
        provider_label(if self.plaid { "plaid" } else { "simplefin" })
    }
    /// The whole link was refused: a Plaid sign-in that ended, or SimpleFIN's saved access.
    pub fn refused(&self) -> bool {
        self.messages.iter().any(|m| m.code == "error.auth")
    }
    /// Banks behind a SimpleFIN link that want you to sign in again there.
    fn signed_out(&self) -> impl Iterator<Item = &str> {
        self.messages.iter().filter(|m| m.code == "con.auth").filter_map(|m| m.institution.as_deref())
    }
    /// What this link says about `bank`: everything for a Plaid sign-in, only its own for SimpleFIN.
    fn about<'a>(&'a self, bank: &'a str) -> impl Iterator<Item = &'a Note> {
        self.messages.iter().filter(move |m| self.plaid || m.institution.as_deref().is_some_and(|i| same_institution(i, bank)))
    }
}

/// The one thing a bank needs from you, as a button on its row.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    /// Plaid's window for this link, with what the button says.
    Plaid(Uuid, &'static str),
    /// It's behind SimpleFIN, so it's fixed on their website.
    SimpleFinSite,
    /// Not connected (any more).
    Connect(&'static str),
}

#[derive(Debug)]
pub struct BankAccount {
    pub cov: AccountCoverage,
    /// "SimpleFIN + Plaid" for one that comes from both (and is counted once).
    pub source: String,
}

#[derive(Debug)]
pub struct Bank {
    pub name: String,
    pub sources: String,
    pub updated: String,
    pub status: &'static str,
    /// The pill's colour: ok, warn, danger or muted.
    pub tone: &'static str,
    pub need: Option<Need>,
    pub notes: Vec<String>,
    pub accounts: Vec<BankAccount>,
    /// Ones you hid or closed.
    pub hidden: Vec<String>,
    /// Its Plaid sign-ins, to add accounts to or remove.
    pub plaid: Vec<Link>,
    /// Which accounts each of those brings, when there's more than one.
    pub brings: Vec<(Uuid, String)>,
    /// The accounts nothing else brings, for each Plaid sign-in: what stops when it's removed.
    pub only_from: Vec<(Uuid, Vec<String>)>,
    pub simplefin: bool,
    pub watched_id: Option<i64>,
    pub by_hand: bool,
}

impl Bank {
    /// "SimpleFIN + Plaid · 2 accounts · Updated today, 3:01 AM"
    pub fn line(&self) -> String {
        let count = if self.accounts.is_empty() { String::new() } else { pluralize(self.accounts.len() as i64, "account") };
        [self.sources.clone(), count, self.updated.clone()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
    }
    /// The accounts a Plaid sign-in brings, when the bank has more than one sign-in to tell apart.
    pub fn brought_by(&self, id: &Uuid) -> Option<&str> {
        self.brings.iter().find(|b| b.0 == *id).map(|b| b.1.as_str())
    }
    /// Asked when removing one of its Plaid sign-ins.
    pub fn remove_question(&self, id: &Uuid) -> String {
        if let Some(names) = self.brought_by(id) {
            let after = if self.simplefin { "SimpleFIN keeps updating what it has too" } else { "What only this sign-in brings stops updating" };
            return format!("Remove this {} sign-in from Plaid ({names})? Accounts and history are kept. {after}.", self.name);
        }
        let stops = self.only_from.iter().find(|x| x.0 == *id).map(|x| x.1.as_slice()).unwrap_or_default();
        let after = match (self.simplefin, stops) {
            (true, []) => "SimpleFIN keeps updating it".to_string(),
            (true, names) => format!("{} stop{} updating, and SimpleFIN keeps updating the rest", names.join(", "), if names.len() == 1 { "s" } else { "" }),
            (false, _) => "Its accounts stop updating".to_string(),
        };
        format!("Remove {} from Plaid? Accounts and history are kept. {after}.", self.name)
    }
}

static RAW_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \([A-Z][A-Z_]+\)").unwrap());

/// The bank a message is about: some only name it in front of the text ("Big Bank: Please sign in again").
fn bank_named(institution: Option<&str>, code: &str, text: &str) -> Option<String> {
    institution.or_else(|| text.split_once(": ").map(|(name, _)| name).filter(|n| !code.starts_with("error") && n.split(' ').count() <= 5)).map(String::from)
}

/// A saved message as it reads next to the bank's name: without that name in front, raw codes, or directions to this page.
pub fn plain(text: &str, bank: Option<&str>) -> String {
    let mut t = RAW_CODE.replace_all(text, "").to_string();
    if let Some(b) = bank {
        while let Some((_, rest)) = t.split_once(": ").filter(|(n, _)| same_institution(n, b)) {
            t = rest.to_string();
        }
    }
    let t = t.replace(" on Settings → Connections", "");
    let mut c = t.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

struct Group {
    name: String,
    watched_id: Option<i64>,
    accounts: Vec<AccountFacts>,
    copies: Vec<AccountFacts>,
    links: Vec<Uuid>,
}

pub fn build(links: &[Link], facts: Vec<AccountFacts>, watched: &[Watched], today: NaiveDate, now: DateTime<Utc>, tz: chrono_tz::Tz) -> Vec<Bank> {
    let new = |name: String, watched_id| Group { name, watched_id, accounts: vec![], copies: vec![], links: vec![] };
    let mut groups: Vec<Group> = watched.iter().map(|w| new(w.name.clone(), Some(w.id))).collect();
    let (copies, mains): (Vec<_>, Vec<_>) = facts.into_iter().partition(|f| f.duplicate_of.is_some());
    for f in mains {
        let name = match f.institution.trim() {
            "" => links.iter().find(|l| Some(l.id) == f.connection_id && l.plaid).map_or("No bank named".to_string(), |l| l.name.clone()),
            i => i.to_string(),
        };
        let at = coverage::match_watched(watched, &f.institution, &f.name)
            .or_else(|| groups.iter().position(|g| g.name == name))
            .or_else(|| groups.iter().position(|g| same_institution(&g.name, &name)))
            .unwrap_or_else(|| {
                groups.push(new(name, None));
                groups.len() - 1
            });
        groups[at].links.extend(f.connection_id);
        groups[at].accounts.push(f);
    }
    for f in copies {
        if let Some(g) = groups.iter_mut().find(|g| g.accounts.iter().any(|a| Some(a.id) == f.duplicate_of)) {
            g.links.extend(f.connection_id);
            g.copies.push(f);
        }
    }
    // A Plaid sign-in that brought no accounts still needs a row, to fix or remove it from.
    for l in links.iter().filter(|l| l.plaid) {
        if groups.iter().any(|g| g.links.contains(&l.id)) {
            continue;
        }
        match groups.iter_mut().find(|g| same_institution(&g.name, &l.name)) {
            Some(g) => g.links.push(l.id),
            None => {
                groups.push(new(l.name.clone(), None));
                groups.last_mut().expect("just added").links.push(l.id);
            }
        }
    }
    let mut banks: Vec<Bank> = groups.into_iter().filter_map(|g| bank(g, links, today, now, tz)).collect();
    // What needs you comes first.
    banks.sort_by_key(|b| (match b.tone { "danger" => 0, "warn" => 1, "ok" => 2, _ => 3 }, b.by_hand, b.name.to_lowercase()));
    banks
}

fn bank(g: Group, links: &[Link], today: NaiveDate, now: DateTime<Utc>, tz: chrono_tz::Tz) -> Option<Bank> {
    let live: Vec<&Link> = links.iter().filter(|l| g.links.contains(&l.id)).collect();
    let (hidden, shown): (Vec<_>, Vec<_>) = g.accounts.into_iter().partition(|a| a.hidden);
    if shown.is_empty() && live.is_empty() && g.watched_id.is_none() {
        return None;
    }
    let source_of = |f: &AccountFacts| {
        let mut s = vec![f.source_label()];
        s.extend(g.copies.iter().filter(|c| c.duplicate_of == Some(f.id)).map(|c| c.source_label()));
        // "Disconnected" only when nothing brings it in any more.
        if s.iter().any(|x| *x != "Disconnected") {
            s.retain(|x| *x != "Disconnected");
        }
        s.sort_by_key(|x| *x == "Plaid");
        s.dedup();
        s.join(" + ")
    };
    let accounts: Vec<BankAccount> = shown.into_iter().map(|f| BankAccount { source: source_of(&f), cov: coverage::evaluate_account(f, today) }).collect();
    let synced: Vec<&AccountCoverage> = accounts.iter().map(|a| &a.cov).filter(|c| !c.facts.by_hand()).collect();
    let by_hand = live.is_empty() && !accounts.is_empty() && synced.is_empty();
    let newest = synced.iter().filter_map(|c| c.facts.balance_date).max();
    let last_success = live.iter().filter_map(|l| l.last_success).max();
    let behind = newest.is_some_and(|d| (today - d).num_days() > STALE_DAYS);
    let signin = live.iter().find(|l| l.plaid && l.refused());
    let site = live.iter().find(|l| !l.plaid && l.about(&g.name).any(|m| m.code.ends_with(".auth")));
    let ended = live.iter().find(|l| !l.plaid && l.refused());
    let permission = live.iter().find(|l| l.messages.iter().any(Note::wants_permission));
    // Two sign-ins at one bank (yours and a partner's, say) are told apart by what they bring.
    let plaid_links: Vec<&&Link> = live.iter().filter(|l| l.plaid).collect();
    let brings: Vec<(Uuid, String)> = if plaid_links.len() < 2 {
        vec![]
    } else {
        plaid_links
            .iter()
            .map(|l| {
                let names: Vec<String> = accounts
                    .iter()
                    .filter(|a| a.cov.facts.connection_id == Some(l.id) || g.copies.iter().any(|c| c.connection_id == Some(l.id) && c.duplicate_of == Some(a.cov.facts.id)))
                    .map(|a| a.cov.facts.name.clone())
                    .collect();
                (l.id, if names.is_empty() { "no accounts".into() } else { names.join(", ") })
            })
            .collect()
    };
    let only_from: Vec<(Uuid, Vec<String>)> = plaid_links
        .iter()
        .map(|l| {
            let own = |a: &&BankAccount| {
                let mut from: Vec<Uuid> = a.cov.facts.connection_id.into_iter().chain(g.copies.iter().filter(|c| c.duplicate_of == Some(a.cov.facts.id)).filter_map(|c| c.connection_id)).collect();
                from.dedup();
                from == [l.id]
            };
            (l.id, accounts.iter().filter(own).map(|a| a.cov.facts.name.clone()).collect())
        })
        .collect();
    // The other service still brings this bank in, so what's wrong with one matters less.
    let still = |bad: &Link| {
        live.iter()
            .find(|l| l.plaid != bad.plaid && !l.refused() && l.last_success.is_some_and(|t| now - t < Duration::days(2)) && !l.about(&g.name).any(|m| m.code.ends_with(".auth")))
            .map(|l| l.service())
    };
    let failing = live.iter().any(|l| l.messages.iter().any(Note::error) && still(l).is_none());
    let day = |d: NaiveDate| ui::within(ui::short_date(d, today));
    let mut notes: Vec<String> = vec![];
    let tone_for = |other: Option<&str>| if other.is_some() { "warn" } else { "danger" };
    let (status, tone, need) = if live.is_empty() && accounts.is_empty() {
        ("Not linked", "danger", Some(Need::Connect("Connect")))
    } else if by_hand {
        ("Added by hand", "muted", None)
    } else if live.is_empty() {
        ("Disconnected", "warn", Some(Need::Connect("Connect again")))
    } else if let Some(l) = signin {
        let other = still(l);
        notes.push(match other {
            Some(o) => format!("Plaid can't get in until you sign in again. {o} still updates it"),
            None => match brings.iter().find(|b| b.0 == l.id) {
                Some((_, names)) => format!("Nothing new arrives for {names} until you sign in again"),
                None => "Nothing new arrives until you sign in again".into(),
            },
        });
        ("Needs sign-in", tone_for(other), Some(Need::Plaid(l.id, "Sign in again")))
    } else if let Some(l) = site {
        let other = still(l);
        notes.push(match other {
            Some(o) => format!("SimpleFIN can't get in. Sign in to it again on SimpleFIN's website. {o} still updates it"),
            None => "SimpleFIN can't get in. Sign in to it again on SimpleFIN's website, then press Sync now here".into(),
        });
        ("Needs sign-in", tone_for(other), Some(Need::SimpleFinSite))
    } else if ended.is_some_and(|l| still(l).is_none()) {
        ("Stopped", "danger", None)
    } else if last_success.is_none() {
        if failing { ("Nothing yet", "danger", None) } else { ("Waiting for data", "muted", None) }
    } else if behind {
        let since = newest.map(day).unwrap_or_default();
        // The link itself is fine, so nothing else says this: the bank behind it has stopped sending.
        match live.iter().find(|l| l.plaid) {
            Some(l) => {
                notes.push(format!("Plaid has had nothing newer since {since}. Signing in again usually fixes it"));
                ("Stopped updating", "warn", Some(Need::Plaid(l.id, "Sign in again")))
            }
            None => {
                notes.push(format!("SimpleFIN has had nothing newer since {since}. Reconnect it on SimpleFIN's website, then press Sync now here"));
                ("Stopped updating", "warn", Some(Need::SimpleFinSite))
            }
        }
    } else if let Some(l) = permission {
        notes.push("Plaid needs your permission to share investments: holdings, what you paid and activity".into());
        ("Needs permission", "warn", Some(Need::Plaid(l.id, "Allow investments")))
    } else if failing {
        // Nothing for you to do, so it doesn't read like a job.
        if live.iter().filter(|l| l.messages.iter().any(Note::error)).all(|l| l.no_answer()) {
            (if live.iter().any(|l| l.given_up_on(now)) { "Not answering" } else { "Will retry" }, "warn", None)
        } else { ("Last sync failed", "warn", None) }
    } else if accounts.is_empty() {
        notes.push("No accounts were shared from this bank".into());
        match live.iter().find(|l| l.plaid) {
            Some(l) => ("No accounts", "warn", Some(Need::Plaid(l.id, "Add accounts"))),
            None => ("No accounts", "warn", None),
        }
    } else if accounts.iter().any(|a| a.source == "Disconnected") {
        let names: Vec<&str> = accounts.iter().filter(|a| a.source == "Disconnected").map(|a| a.cov.facts.name.as_str()).collect();
        notes.push(format!("{} {} no longer connected", names.join(", "), if names.len() == 1 { "is" } else { "are" }));
        ("Partly connected", "warn", Some(Need::Connect("Connect again")))
    } else if synced.iter().any(|c| !c.complete()) {
        for c in synced.iter().filter(|c| !c.complete()) {
            let missing: Vec<&str> =
                [("balance", c.balance), ("transactions", c.transactions), ("holdings", c.holdings)].iter().filter(|(_, k)| *k == Check::Missing).map(|(n, _)| *n).collect();
            notes.push(format!("{}: no {} yet", c.facts.name, missing.join(" or ")));
        }
        ("Partly there", "warn", None)
    } else if synced.iter().any(|c| !c.fresh) {
        for c in synced.iter().filter(|c| !c.fresh) {
            notes.push(match c.facts.balance_date {
                Some(d) => format!("{}: nothing new since {}", c.facts.name, day(d)),
                None => format!("{}: no balance yet", c.facts.name),
            });
        }
        ("Partly behind", "warn", None)
    } else {
        ("Up to date", "ok", None)
    };
    if let Some((o, _)) = ended.and_then(|l| Some((still(l)?, l))) {
        notes.push(format!("SimpleFIN can't get in until it has a new setup token. {o} still updates this bank"));
    }
    // Whatever else its links say, once.
    for l in &live {
        for m in l.about(&g.name) {
            if m.code == "error.auth" || m.code.ends_with(".auth") || m.wants_permission() || (permission.is_some() && m.code == "plaid.no_investments") {
                continue;
            }
            let t = plain(&m.text, Some(&g.name));
            if !notes.contains(&t) {
                notes.push(t);
            }
        }
    }
    let mut services: Vec<&str> = vec![];
    for l in &live {
        if !services.contains(&l.service()) {
            services.push(l.service());
        }
    }
    services.sort_by_key(|s| *s == "Plaid");
    let updated = match (by_hand, last_success) {
        (true, _) | (_, None) => newest.map(|d| format!("Last updated {}", day(d))).unwrap_or_default(),
        (_, Some(_)) if behind => format!("Last updated {}", newest.map(day).unwrap_or_default()),
        (_, Some(t)) => format!("Updated {}", ui::within(ui::time_label(Some(t), tz))),
    };
    Some(Bank {
        sources: services.join(" + "),
        updated,
        status,
        tone,
        need,
        notes,
        hidden: hidden.into_iter().map(|h| h.name).collect(),
        accounts,
        simplefin: live.iter().any(|l| !l.plaid),
        brings,
        only_from,
        plaid: live.iter().filter(|l| l.plaid).map(|l| (*l).clone()).collect(),
        watched_id: g.watched_id,
        by_hand,
        name: g.name,
    })
}

pub async fn links(db: &mut sqlx::PgConnection) -> sqlx::Result<Vec<Link>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        provider: String,
        label: String,
        created_at: DateTime<Utc>,
        last_success_at: Option<DateTime<Utc>>,
        last_messages: Value,
        backoff_until: Option<DateTime<Utc>>,
    }
    let rows: Vec<Row> = sqlx::query_as("SELECT id, provider, label, created_at, last_success_at, last_messages, backoff_until FROM connections ORDER BY created_at").fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let plaid = r.provider == "plaid";
            Link {
                id: r.id,
                plaid,
                name: if plaid { r.label.trim_end_matches("(Plaid)").trim().to_string() } else { "SimpleFIN".into() },
                created_at: r.created_at,
                last_success: r.last_success_at,
                messages: r
                    .last_messages
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|m| Note {
                        code: m["code"].as_str().unwrap_or("").into(),
                        text: m["message"].as_str().unwrap_or("").into(),
                        institution: bank_named(m["institution"].as_str(), m["code"].as_str().unwrap_or(""), m["message"].as_str().unwrap_or("")),
                    })
                    .collect(),
                paused_until: r.backoff_until,
            }
        })
        .collect())
}

/// Just the names of the banks you have to sign in to again.
pub fn sign_in_again(links: &[Link]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in links {
        let named = l.refused().then_some(l.name.as_str()).into_iter().chain(l.signed_out());
        for name in named {
            if !out.iter().any(|o| o == name) {
                out.push(name.into());
            }
        }
    }
    out
}

/// A daily sync missed is a day plus a few hours without one.
const BEHIND_HOURS: i64 = 30;

/// No answer for this long is more than a bad night: time to look into it yourself.
const PATIENCE_DAYS: i64 = 3;

/// Why a link isn't current.
#[derive(Clone, Copy, PartialEq)]
enum Late {
    /// Only you can fix it.
    Refused,
    Payment,
    /// It never got to ask: saved keys that can't be read, say.
    Broken,
    Paused,
    /// Nothing came back. `retrying`: that's what the last try found, and not for so long that it's worth looking into.
    Quiet { retrying: bool },
}

impl Link {
    fn no_answer(&self) -> bool {
        self.messages.iter().any(Note::no_answer)
    }
    /// It has gone without an answer for so long that waiting isn't the advice any more.
    fn given_up_on(&self, now: DateTime<Utc>) -> bool {
        self.no_answer() && now - self.last_success.unwrap_or(self.created_at) > Duration::days(PATIENCE_DAYS)
    }
    fn late(&self, now: DateTime<Utc>, tz: Tz) -> Option<Late> {
        let has = |code: &str| self.messages.iter().any(|m| m.code == code);
        let last = self.last_success.unwrap_or(self.created_at);
        let day = |t: DateTime<Utc>| t.with_timezone(&tz).date_naive();
        if self.refused() {
            Some(Late::Refused)
        } else if has("error.payment") {
            Some(Late::Payment)
        } else if has("error.internal") {
            Some(Late::Broken)
        } else if self.paused_until.is_some_and(|t| t > now) {
            Some(Late::Paused)
        // A try that failed after one that worked today leaves today's numbers: nothing to warn about yet.
        } else if now - last > Duration::hours(BEHIND_HOURS) || (self.no_answer() && (self.last_success.is_none() || day(last) < day(now))) {
            Some(Late::Quiet { retrying: self.no_answer() && !self.given_up_on(now) })
        } else {
            None
        }
    }
}

/// An account and every link that brings it: two for one that comes through both services.
#[derive(Clone, Debug)]
pub struct Fed {
    pub bank: String,
    pub from: Vec<Uuid>,
}

/// What the sidebar, Overview and Accounts say about syncing.
#[derive(Debug, PartialEq)]
pub struct Freshness {
    /// Everything that isn't behind was synced at least this recently. None when nothing has.
    pub last: Option<DateTime<Utc>>,
    /// What needs you first, then what's behind, by bank: a service's name means little to most people.
    pub attention: Vec<String>,
    /// What's behind is asked for again, and there's nothing for you to do yet.
    pub retrying: bool,
}

pub fn freshness(links: &[Link], fed: &[Fed], now: DateTime<Utc>, tz: Tz) -> Freshness {
    let late: Vec<(&Link, Late)> = links.iter().filter_map(|l| Some((l, l.late(now, tz)?))).collect();
    let mut attention: Vec<String> = vec![];
    for l in links {
        match l.late(now, tz) {
            Some(Late::Refused) if l.plaid => attention.push(format!("{} needs you to sign in again", l.name)),
            Some(Late::Refused) => attention.push("SimpleFIN needs a new setup token".into()),
            Some(Late::Payment) => attention.push(format!("{} needs a payment to keep syncing", l.name)),
            Some(Late::Broken) => attention.push(format!("{} couldn't sync", l.name)),
            _ => {}
        }
        attention.extend(l.signed_out().map(|i| format!("{i} needs you to sign in again on SimpleFIN")));
    }
    for (l, _) in late.iter().filter(|(_, w)| *w == Late::Paused) {
        attention.push(format!("{} asked for a break, so syncing is paused", l.name));
    }
    // Banks that nothing current brings, by the day they're from.
    let quiet = |id: &Uuid| late.iter().any(|(l, w)| l.id == *id && matches!(w, Late::Quiet { .. }));
    let mut days: std::collections::BTreeMap<NaiveDate, Vec<&str>> = Default::default();
    for f in fed.iter().filter(|f| f.from.iter().any(quiet) && f.from.iter().all(|id| late.iter().any(|(l, _)| l.id == *id))) {
        let Some(last) = links.iter().filter(|l| f.from.contains(&l.id)).filter_map(|l| l.last_success).max() else { continue };
        let banks = days.entry(last.with_timezone(&tz).date_naive()).or_default();
        if !banks.iter().any(|b| same_institution(b, &f.bank)) {
            banks.push(&f.bank);
        }
    }
    let today = now.with_timezone(&tz).date_naive();
    attention.extend(days.iter().map(|(day, banks)| {
        let who = match banks.as_slice() {
            [one] => one.to_string(),
            [a, b] => format!("{a} and {b}"),
            many => format!("{} banks", many.len()),
        };
        format!("{who} last updated {}", ui::within(ui::day_label(*day, today)))
    }));
    let unheard = late.iter().filter(|(l, w)| matches!(w, Late::Quiet { .. }) && l.last_success.is_none());
    attention.extend(unheard.map(|(l, _)| format!("No data from {} yet", l.name)));
    let mut seen = std::collections::HashSet::new();
    attention.retain(|a| seen.insert(a.clone()));
    Freshness {
        last: links.iter().filter(|l| l.late(now, tz).is_none()).filter_map(|l| l.last_success).min(),
        retrying: !attention.is_empty() && !late.is_empty() && late.iter().all(|(_, w)| *w == Late::Quiet { retrying: true }) && links.iter().all(|l| l.signed_out().next().is_none()),
        attention,
    }
}

/// "last_sync_label", "attention" and "retrying", for the pages that say how current things are.
pub async fn sync_state(db: &mut sqlx::PgConnection, tz: Tz) -> sqlx::Result<Value> {
    // The made-up accounts never sync, so they're never behind.
    let links = if crate::demo::is_sample(&mut *db).await? { vec![] } else { links(&mut *db).await? };
    let fed: Vec<(String, Vec<Uuid>)> = sqlx::query_as(
        "SELECT a.institution, array_agg(DISTINCT x.connection_id) FROM accounts a JOIN accounts x ON x.id = a.id OR x.duplicate_of = a.id
         WHERE a.duplicate_of IS NULL AND NOT a.hidden AND a.closed_on IS NULL AND x.connection_id IS NOT NULL GROUP BY a.id ORDER BY a.institution",
    )
    .fetch_all(&mut *db)
    .await?;
    let fed: Vec<Fed> = fed.into_iter().map(|(bank, from)| Fed { bank, from }).collect();
    let f = freshness(&links, &fed, Utc::now(), tz);
    let last = match f.last {
        Some(t) => Some(t),
        None => crate::models::last_sync_success(&mut *db).await?,
    };
    Ok(serde_json::json!({ "last_sync_label": ui::time_label(last, tz), "attention": f.attention, "retrying": f.retrying }))
}

/// Services that aren't answering, for the line above the list: since when, when they're asked again, and when to worry.
pub fn unanswered(links: &[Link], now: DateTime<Utc>, tz: Tz) -> Option<String> {
    let today = now.with_timezone(&tz).date_naive();
    let quiet: Vec<&Link> = links.iter().filter(|l| l.no_answer() && !l.refused()).collect();
    // By the day each last answered, the longest ago first; never at all before that.
    let mut since: std::collections::BTreeMap<Option<NaiveDate>, Vec<String>> = Default::default();
    for l in &quiet {
        // Plaid as a whole isn't to blame when it answers for other banks.
        let partly = l.plaid && links.iter().any(|o| o.plaid && !o.no_answer());
        let who = if partly { format!("Plaid ({})", l.name) } else { l.service().to_string() };
        let names = since.entry(l.last_success.map(|t| t.with_timezone(&tz).date_naive())).or_default();
        if !names.contains(&who) {
            names.push(who);
        }
    }
    let mut said: Vec<String> = since
        .iter()
        .map(|(day, names)| {
            let (who, has) = (names.join(" and "), if names.len() == 1 { "hasn't" } else { "haven't" });
            match day {
                None => format!("{who} {has} answered yet"),
                Some(d) if *d >= today => format!("{who} didn't answer the last sync"),
                Some(d) => format!("{who} {has} answered since {}", ui::within(ui::day_label(*d, today))),
            }
        })
        .collect();
    let mut stuck: Vec<&str> = quiet.iter().filter(|l| l.given_up_on(now)).map(|l| l.service()).collect();
    stuck.sort();
    stuck.dedup();
    said.push(if stuck.is_empty() {
        format!("Lumaurel tries again at least once a day, so there's nothing you need to do unless it lasts more than {PATIENCE_DAYS} days")
    } else {
        let sites: Vec<String> = stuck.iter().map(|s| format!("{s}'s")).collect();
        format!("Lumaurel keeps trying every day, but this is longer than usual. Press Sync now, and if that doesn't help, check {} website for an outage", sites.join(" and "))
    });
    (!quiet.is_empty()).then(|| said.join(". "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-08T15:00:00Z".parse().unwrap()
    }
    fn link(n: u128, plaid: bool, name: &str) -> Link {
        Link { id: Uuid::from_u128(n), plaid, name: name.into(), created_at: now() - Duration::days(90), last_success: Some(now() - Duration::hours(3)), messages: vec![], paused_until: None }
    }
    fn note(code: &str, text: &str, inst: Option<&str>) -> Note {
        Note { code: code.into(), text: text.into(), institution: inst.map(String::from) }
    }
    fn acct(n: u128, inst: &str, l: Option<&Link>) -> AccountFacts {
        AccountFacts {
            id: Uuid::from_u128(n),
            connection_id: l.map(|l| l.id),
            source: l.map_or("disconnected", |l| if l.plaid { "plaid" } else { "simplefin" }).into(),
            ..coverage::tests::facts(inst, &format!("Account {n}"), "savings")
        }
    }
    fn banks(links: &[Link], facts: Vec<AccountFacts>) -> Vec<Bank> {
        build(links, facts, &[], now().date_naive(), now(), chrono_tz::UTC)
    }

    #[test]
    fn a_bank_seen_through_both_services_is_one_row() {
        let (sf, chase) = (link(1, false, "SimpleFIN"), link(2, true, "Chase"));
        let mut copy = acct(11, "JPMorgan", Some(&chase));
        copy.duplicate_of = Some(Uuid::from_u128(10));
        copy.hidden = true;
        let b = banks(&[sf.clone(), chase.clone()], vec![acct(10, "Chase Bank", Some(&sf)), copy, acct(12, "Ally", Some(&sf))]);
        assert_eq!(b.len(), 2);
        let c = b.iter().find(|b| b.name == "Chase Bank").unwrap();
        assert_eq!((c.sources.as_str(), c.status, c.accounts.len(), c.plaid.len()), ("SimpleFIN + Plaid", "Up to date", 1, 1));
        assert_eq!(c.accounts[0].source, "SimpleFIN + Plaid");
        assert!(c.remove_question(&chase.id).ends_with("SimpleFIN keeps updating it."));
        let b2 = banks(&[sf.clone(), chase.clone()], vec![acct(10, "Chase Bank", Some(&sf)), acct(13, "Chase Bank", Some(&chase))]);
        assert!(b2[0].remove_question(&chase.id).ends_with("Account 13 stops updating, and SimpleFIN keeps updating the rest."), "{}", b2[0].remove_question(&chase.id));
        assert!(c.need.is_none() && c.notes.is_empty() && c.hidden.is_empty(), "{c:?}");
    }

    #[test]
    fn each_bank_offers_the_one_thing_it_needs() {
        let mut chase = link(2, true, "Chase");
        chase.messages = vec![note("error.auth", "Chase needs you to sign in again", None)];
        let b = banks(std::slice::from_ref(&chase), vec![acct(10, "Chase", Some(&chase))]);
        assert_eq!((b[0].status, b[0].tone, b[0].need.clone()), ("Needs sign-in", "danger", Some(Need::Plaid(chase.id, "Sign in again"))));
        // SimpleFIN still brings it in, so it's less urgent.
        let sf = link(1, false, "SimpleFIN");
        let mut copy = acct(11, "Chase", Some(&chase));
        copy.duplicate_of = Some(Uuid::from_u128(10));
        let b = banks(&[sf.clone(), chase.clone()], vec![acct(10, "Chase", Some(&sf)), copy]);
        assert_eq!(b[0].tone, "warn");
        assert!(b[0].notes[0].contains("SimpleFIN still updates it"));
        // The other way round it carries on, and says why SimpleFIN doesn't.
        let mut ended = sf.clone();
        ended.messages = vec![note("error.auth", "SimpleFIN rejected the saved access", None)];
        let fine = link(2, true, "Chase");
        let mut copy = acct(11, "Chase", Some(&fine));
        copy.duplicate_of = Some(Uuid::from_u128(10));
        let b = banks(&[ended, fine], vec![acct(10, "Chase", Some(&sf)), copy]);
        assert_eq!((b[0].status, b[0].notes.len()), ("Up to date", 1), "{:?}", b[0].notes);

        let mut broker = link(3, true, "Big Broker");
        broker.messages = vec![
            note("plaid.no_investments", "Big Broker: Plaid needs your permission to share holdings. … (ADDITIONAL_CONSENT_REQUIRED)", Some("Big Broker")),
            note("plaid.no_investments", "Big Broker: Plaid needs your permission to share investment activity", Some("Big Broker")),
        ];
        let b = banks(std::slice::from_ref(&broker), vec![acct(10, "Big Broker", Some(&broker))]);
        assert_eq!((b[0].need.clone(), b[0].notes.len()), (Some(Need::Plaid(broker.id, "Allow investments")), 1), "{:?}", b[0].notes);

        let mut sf = link(1, false, "SimpleFIN");
        sf.messages = vec![note("con.auth", "First Harbor Bank: First Harbor Bank: Please reauthenticate", Some("First Harbor Bank"))];
        let b = banks(std::slice::from_ref(&sf), vec![acct(10, "First Harbor Bank", Some(&sf)), acct(11, "Ally", Some(&sf))]);
        assert_eq!((b[0].name.as_str(), b[0].need.clone()), ("First Harbor Bank", Some(Need::SimpleFinSite)));
        assert_eq!(b[1].status, "Up to date", "the other bank is fine");
        assert_eq!(bank_named(None, "con.auth", "First Harbor Bank: Please reauthenticate").as_deref(), Some("First Harbor Bank"));
        assert_eq!(plain("First Harbor Bank: First Harbor Bank: slow down (SOME_CODE)", Some("First Harbor Bank")), "Slow down");
    }

    #[test]
    fn two_sign_ins_at_one_bank_are_told_apart() {
        let (mut mine, theirs) = (link(1, true, "Chase"), link(2, true, "Chase"));
        mine.messages = vec![note("error.auth", "", None)];
        let b = banks(&[mine.clone(), theirs.clone()], vec![acct(10, "Chase", Some(&mine)), acct(11, "Chase", Some(&theirs))]);
        assert_eq!((b.len(), b[0].notes[0].as_str(), b[0].tone), (1, "Nothing new arrives for Account 10 until you sign in again", "danger"));
        assert_eq!(b[0].brought_by(&theirs.id), Some("Account 11"));
        assert!(b[0].remove_question(&mine.id).contains("(Account 10)"));
        // One account's link was removed while the bank is still there through another.
        let b = banks(std::slice::from_ref(&theirs), vec![acct(10, "Chase", None), acct(11, "Chase", Some(&theirs))]);
        assert_eq!((b[0].status, b[0].notes[0].as_str()), ("Partly connected", "Account 10 is no longer connected"));
    }

    #[test]
    fn stopped_empty_and_removed_banks_say_so() {
        let chase = link(2, true, "Chase");
        // Signed in, but no account was shared.
        let b = banks(std::slice::from_ref(&chase), vec![]);
        assert_eq!((b.len(), b[0].name.as_str(), b[0].status, b[0].plaid.len()), (1, "Chase", "No accounts", 1));
        // Its link was removed: the accounts stay, and nothing says they're current.
        let b = banks(&[], vec![acct(10, "Chase", None)]);
        assert_eq!((b[0].status, b[0].updated.as_str(), b[0].need.clone()), ("Disconnected", "Last updated yesterday", Some(Need::Connect("Connect again"))));
        // The link works but the bank behind it sends the same old balance.
        let mut old = acct(10, "Chase", Some(&chase));
        old.balance_date = NaiveDate::from_ymd_opt(2026, 11, 3);
        let b = banks(std::slice::from_ref(&chase), vec![old]);
        assert_eq!((b[0].status, b[0].updated.as_str()), ("Stopped updating", "Last updated Nov 3"));
        // By hand: never "out of date", and not one of the banks that can be.
        let mut hand = acct(10, "Credit Union", None);
        hand.source = "manual / CSV".into();
        hand.balance_date = NaiveDate::from_ymd_opt(2026, 1, 3);
        assert!(banks(&[], vec![hand])[0].by_hand);
        // Everything hidden and nothing connected: no row.
        let mut gone = acct(10, "Chase", None);
        gone.hidden = true;
        assert!(banks(&[], vec![gone]).is_empty());
    }

    fn fed(bank: &str, from: &[&Link]) -> Fed {
        Fed { bank: bank.into(), from: from.iter().map(|l| l.id).collect() }
    }
    fn says(links: &[Link], fed: &[Fed]) -> (Vec<String>, bool) {
        let f = freshness(links, fed, now(), chrono_tz::America::New_York);
        (f.attention, f.retrying)
    }
    fn hours(l: &mut Link, n: i64) {
        l.last_success = Some(now() - Duration::hours(n));
    }

    #[test]
    fn what_is_behind_is_said_by_bank_and_day() {
        let (mut sf, mut chase) = (link(1, false, "SimpleFIN"), link(2, true, "Chase"));
        let four = [fed("Ally", &[&sf]), fed("Ally", &[&sf]), fed("Beacon", &[&sf]), fed("Citi", &[&sf]), fed("Chase", &[&chase, &sf])];
        let all = |sf: &Link, chase: &Link| says(&[sf.clone(), chase.clone()], &four);
        assert_eq!(all(&sf, &chase), (vec![], false));
        // It didn't answer, but today's numbers are in.
        sf.messages = vec![note("error.network", "", None)];
        assert_eq!(all(&sf, &chase), (vec![], false));
        // Chase comes through Plaid too, so it's current.
        hours(&mut sf, 31);
        assert_eq!(all(&sf, &chase), (vec!["3 banks last updated yesterday".into()], true));
        assert_eq!(says(&[sf.clone(), chase.clone()], &four[..3]).0, ["Ally and Beacon last updated yesterday"]);
        // Both down: one sentence when it's the same day, two when it isn't.
        chase.messages = sf.messages.clone();
        hours(&mut chase, 31);
        assert_eq!(all(&sf, &chase).0, ["4 banks last updated yesterday"]);
        hours(&mut sf, 24 * 8);
        assert_eq!(all(&sf, &chase).0, ["3 banks last updated Nov 30", "Chase last updated yesterday"]);
        // A night missed without an error on record (the app was off): behind, but no promise about it.
        sf.messages = vec![];
        hours(&mut chase, 3);
        assert_eq!(all(&sf, &chase), (vec!["3 banks last updated Nov 30".into()], false));
        hours(&mut sf, 29);
        assert_eq!(all(&sf, &chase), (vec![], false));
        // Everything it brings also comes another way.
        hours(&mut sf, 24 * 8);
        assert!(says(&[sf.clone(), chase.clone()], &four[4..]).0.is_empty());
        sf.last_success = None;
        assert_eq!(says(&[sf], &[]).0, ["No data from SimpleFIN yet"]);
    }

    #[test]
    fn what_needs_you_comes_first_and_is_never_called_retrying() {
        let (mut sf, mut chase) = (link(1, false, "SimpleFIN"), link(2, true, "Chase"));
        let both = [fed("Ally", &[&sf]), fed("Chase", &[&chase])];
        sf.messages = vec![note("error.network", "", None)];
        hours(&mut sf, 31);
        chase.messages = vec![note("error.auth", "", None)];
        assert_eq!(says(&[sf.clone(), chase.clone()], &both), (vec!["Chase needs you to sign in again".into(), "Ally last updated yesterday".into()], false));
        for (code, said) in [("error.payment", "SimpleFIN needs a payment to keep syncing"), ("error.internal", "SimpleFIN couldn't sync"), ("error.auth", "SimpleFIN needs a new setup token")] {
            // However recent the last success.
            hours(&mut sf, 1);
            sf.messages = vec![note(code, "", None)];
            assert_eq!(says(std::slice::from_ref(&sf), &both), (vec![said.into()], false));
        }
        sf.messages = vec![note("error.rate_limit", "", None)];
        sf.paused_until = Some(now() + Duration::hours(5));
        assert_eq!(says(std::slice::from_ref(&sf), &both).0, ["SimpleFIN asked for a break, so syncing is paused"]);
        sf.paused_until = None;
        sf.messages = vec![note("con.auth", "", Some("Ally"))];
        assert_eq!(says(&[sf], &both), (vec!["Ally needs you to sign in again on SimpleFIN".into()], false));
    }

    #[test]
    fn synced_is_the_oldest_of_what_is_current() {
        let last = |l: &[Link]| freshness(l, &[], now(), chrono_tz::America::New_York).last;
        let (mut sf, mut chase) = (link(1, false, "SimpleFIN"), link(2, true, "Chase"));
        assert_eq!(last(&[]), None);
        hours(&mut chase, 1);
        assert_eq!(last(&[sf.clone(), chase.clone()]), sf.last_success);
        hours(&mut sf, 50);
        assert_eq!(last(&[sf, chase.clone()]), chase.last_success);
    }

    #[test]
    fn a_service_that_does_not_answer_says_since_when_and_when_to_worry() {
        let tz = chrono_tz::America::New_York;
        let line = |l: &[Link]| unanswered(l, now(), tz).unwrap_or_default();
        let (mut sf, mut chase, finch) = (link(1, false, "SimpleFIN"), link(2, true, "Chase"), link(3, true, "Finch"));
        assert_eq!(line(&[sf.clone(), chase.clone()]), "");
        sf.messages = vec![note("error.network", "", None)];
        assert!(line(std::slice::from_ref(&sf)).starts_with("SimpleFIN didn't answer the last sync. Lumaurel tries again at least once a day"));
        hours(&mut sf, 48);
        let said = line(&[sf.clone(), chase.clone()]);
        assert!(said.starts_with("SimpleFIN hasn't answered since Sunday. ") && said.ends_with("nothing you need to do unless it lasts more than 3 days"), "{said}");
        // Plaid answers for Finch, so only Chase is named.
        chase.messages = sf.messages.clone();
        hours(&mut chase, 48);
        assert!(line(&[sf.clone(), chase.clone(), finch]).starts_with("SimpleFIN and Plaid (Chase) haven't answered since Sunday. "));
        // Past three days it's no longer "nothing to do", on any page.
        let fed = [fed("Ally", &[&sf])];
        assert!(says(std::slice::from_ref(&sf), &fed).1);
        hours(&mut sf, 73);
        assert!(!says(std::slice::from_ref(&sf), &fed).1);
        let said = line(&[sf.clone(), chase]);
        assert!(said.starts_with("SimpleFIN hasn't answered since Saturday. Plaid hasn't answered since Sunday. ") && said.ends_with("Press Sync now, and if that doesn't help, check SimpleFIN's website for an outage"), "{said}");
        sf.last_success = None;
        assert!(line(&[sf]).starts_with("SimpleFIN hasn't answered yet. "));
    }
}
