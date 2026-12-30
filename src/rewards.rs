//! What each credit card gives back, by category: the published rates of cards the app knows (src/cards.json, which updates
//! itself), or ones you typed.
//! Only rates are kept. Which card is best for a category is worked out on the page (web/src/rewards.ts).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::{settings, Account, Category};
use crate::providers::http::Http;

/// One line of a card's rates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    /// Percent back, or points per dollar.
    pub rate: f64,
    /// They count for the categories under them too.
    #[serde(default)]
    pub category_ids: Vec<i64>,
    /// Only there ("Amazon"), so it isn't the category's usual rate. Empty: anywhere.
    #[serde(default)]
    pub at: String,
    /// "$1,500 a quarter".
    #[serde(default)]
    pub limit: String,
    pub from: Option<NaiveDate>,
    pub until: Option<NaiveDate>,
}

/// What's kept for a card. With a preset its published rates are used, so they stay right when the app is updated.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub preset: Option<String>,
    #[serde(default = "one")]
    pub point_cents: f64,
    #[serde(default)]
    pub base: f64,
    #[serde(default)]
    pub rates: Vec<Rate>,
}

fn one() -> f64 {
    1.0
}

#[derive(Serialize)]
pub struct Preset {
    pub key: String,
    pub name: String,
    pub issuer: String,
    /// It earns points, whose worth is up to you.
    pub points: bool,
    pub base: f64,
    pub rates: Vec<Rate>,
}

// ---- The cards the app knows ------------------------------------------------------

/// Published rates of US cards, made by script/update-cards.mjs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Catalog {
    pub as_of: NaiveDate,
    pub cards: Vec<Known>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Known {
    pub key: String,
    pub name: String,
    pub issuer: String,
    /// Other names banks give it.
    #[serde(default)]
    pub names: Vec<String>,
    /// The one meant when a name says no more than the bank.
    #[serde(default)]
    pub usual: bool,
    #[serde(default)]
    pub points: bool,
    pub base: f64,
    pub rates: Vec<Line>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Line {
    pub rate: f64,
    /// What issuers call these purchases: KINDS.
    pub kinds: Vec<String>,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub limit: String,
    pub from: Option<NaiveDate>,
    pub until: Option<NaiveDate>,
}

/// The rates this version came with.
static BUILT_IN: LazyLock<Catalog> = LazyLock::new(|| read(include_str!("cards.json")).expect("src/cards.json"));
/// The same file as it is now, so new rates arrive without updating the app.
const LATEST: &str = "https://raw.githubusercontent.com/apatel78/Lumaurel/main/src/cards.json";
/// Where the last one fetched is kept, with when it was asked for.
const KEPT: &str = "card_catalog";

#[derive(Serialize, Deserialize)]
struct Kept {
    asked_at: DateTime<Utc>,
    catalog: Option<Catalog>,
}

/// A catalog, unless something in it makes no sense.
fn read(text: &str) -> Option<Catalog> {
    let c: Catalog = serde_json::from_str(text).ok()?;
    let percent = |r: f64| (0.0..=100.0).contains(&r);
    let short = |s: &str| s.chars().count() <= 120;
    let fine = (50..=2000).contains(&c.cards.len())
        && c.cards.iter().all(|k| {
            percent(k.base) && short(&k.key) && short(&k.name) && short(&k.issuer) && k.rates.len() <= 50 && k.rates.iter().all(|r| percent(r.rate) && short(&r.at) && short(&r.limit) && r.kinds.iter().all(|k| short(k)))
        });
    fine.then_some(c)
}

/// The newest rates there are: asked for once a day, and the ones the app came with when that fails.
pub async fn catalog(db: &mut PgConnection, http: &dyn Http, now: DateTime<Utc>) -> sqlx::Result<Catalog> {
    let kept: Option<Kept> = settings::get(db, KEPT).await?.and_then(|v| serde_json::from_value(v).ok());
    let mut have = None;
    let mut due = true;
    if let Some(k) = kept {
        due = now - k.asked_at > Duration::days(1);
        have = k.catalog;
    }
    if due {
        let answer = http.call("GET", LATEST, vec![], None, std::time::Duration::from_secs(4)).await;
        if let Some(c) = answer.ok().filter(|r| r.status == 200).and_then(|r| read(&r.body)) {
            have = Some(c);
        }
        // Kept when it failed too, so a page never waits for it twice in a day.
        settings::set(db, KEPT, &serde_json::json!(Kept { asked_at: now, catalog: have.clone() })).await?;
    }
    Ok(have.filter(|c| c.as_of > BUILT_IN.as_of).unwrap_or_else(|| BUILT_IN.clone()))
}

/// What card issuers call a kind of purchase, and which of your categories that is.
struct Kind {
    id: &'static str,
    label: &'static str,
    /// The built-in category that is exactly this.
    key: &'static str,
    /// Or yours, when a word of its name starts with one of these.
    words: &'static [&'static str],
    /// Without either, the wider built-in category it's a part of.
    part_of: &'static str,
}

const fn kind(id: &'static str, label: &'static str, key: &'static str, words: &'static [&'static str], part_of: &'static str) -> Kind {
    Kind { id, label, key, words, part_of }
}

const KINDS: [Kind; 21] = [
    kind("dining", "Restaurants", "dining", &["dining", "restaurant", "takeout", "drinks", "bars", "coffee"], ""),
    kind("groceries", "Grocery stores", "groceries", &["grocer", "supermarket"], ""),
    kind("wholesale_clubs", "Wholesale clubs", "", &["wholesale", "costco"], "groceries"),
    kind("gas", "Gas stations", "", &["gas", "fuel"], "transportation"),
    kind("ev_charging", "EV charging", "", &["charging"], "transportation"),
    kind("transit", "Transit and rideshare", "", &["transit", "rideshare", "taxi", "uber", "parking", "toll"], "transportation"),
    kind("rideshare", "Rideshare", "", &["rideshare", "taxi", "uber", "lyft"], "transportation"),
    kind("travel", "Travel", "travel", &["travel"], ""),
    kind("flights", "Flights", "", &["flight", "airfare", "airline"], "travel"),
    kind("hotels", "Hotels", "", &["hotel", "lodging"], "travel"),
    kind("vacation_rentals", "Vacation rentals", "", &["airbnb", "rentals"], "travel"),
    kind("car_rental", "Rental cars", "", &["rental"], "travel"),
    kind("streaming", "Streaming", "", &["streaming"], "subscriptions"),
    kind("entertainment", "Entertainment", "entertainment", &["entertainment", "movie", "concert", "activit"], ""),
    kind("online_retail", "Shopping", "shopping", &["shopping"], ""),
    kind("home_improvement", "Home improvement stores", "", &["improvement", "renovation"], ""),
    kind("utilities", "Utilities", "", &["utilit"], "housing"),
    kind("rent", "Rent", "", &["rent"], "housing"),
    kind("telecom", "Phone and internet", "", &["phone", "internet"], "housing"),
    kind("drugstores", "Drugstores", "", &["drugstore", "pharmac"], "health"),
    kind("fitness_wellness", "Gyms and fitness", "", &["gym", "fitness"], "health"),
];

/// "EV charging" keeps its capitals.
fn lower(s: &str) -> String {
    if s.starts_with("EV") { s.into() } else { s.to_lowercase() }
}

/// A line in terms of your categories. One that is only part of a category says which part.
fn lines(l: &Line, cats: &[Category]) -> Vec<Rate> {
    let usable = || cats.iter().filter(|c| c.kind == "expense" && !c.archived);
    let rate = |category_ids: Vec<i64>, at: &str| Rate { rate: l.rate, category_ids, at: at.into(), limit: l.limit.clone(), from: l.from, until: l.until };
    if l.kinds.is_empty() {
        return vec![rate(vec![], &l.at)];
    }
    let (mut whole, mut parts): (Vec<i64>, Vec<(Vec<i64>, String)>) = (vec![], vec![]);
    for id in &l.kinds {
        let Some(k) = KINDS.iter().find(|k| k.id == id) else {
            let mut label = id.replace('_', " ");
            label[..1].make_ascii_uppercase();
            parts.push((vec![], label));
            continue;
        };
        let is = |c: &&Category| {
            let name = c.name.to_lowercase();
            (!k.key.is_empty() && c.key.as_deref() == Some(k.key))
                // "Housing & Utilities" has the rent in it.
                || (!name.contains("housing") && name.split(|ch: char| !ch.is_alphanumeric()).any(|w| k.words.iter().any(|x| w.starts_with(x))))
        };
        let found: Vec<i64> = usable().filter(is).map(|c| c.id).collect();
        if !found.is_empty() {
            whole.extend(found);
            continue;
        }
        let wider: Vec<i64> = usable().filter(|c| !k.part_of.is_empty() && (c.key.as_deref() == Some(k.part_of) || words(&c.name).any(|w| w == k.part_of))).map(|c| c.id).collect();
        match parts.iter_mut().find(|(ids, _)| *ids == wider) {
            Some((_, label)) => *label = format!("{label}, {}", lower(k.label)),
            None => parts.push((wider, k.label.into())),
        }
    }
    // One under another that's already here is covered by it.
    let all = whole.clone();
    whole.retain(|id| !cats.iter().any(|c| c.id == *id && c.parent_ids.iter().any(|p| all.contains(p))));
    let mut seen = std::collections::HashSet::new();
    whole.retain(|id| seen.insert(*id));
    let mut out = if whole.is_empty() { vec![] } else { vec![rate(whole, &l.at)] };
    out.extend(parts.into_iter().map(|(ids, label)| rate(ids, &if l.at.is_empty() { label } else { format!("{}: {label}", l.at) })));
    out
}

/// The cards the app knows, with their rates in terms of your categories.
pub fn presets(catalog: &Catalog, cats: &[Category]) -> Vec<Preset> {
    catalog
        .cards
        .iter()
        .map(|k| Preset { key: k.key.clone(), name: k.name.clone(), issuer: k.issuer.clone(), points: k.points, base: k.base, rates: k.rates.iter().flat_map(|l| lines(l, cats)).collect() })
        .collect()
}

/// Says nothing about which card it is.
const PLAIN: [&str; 24] = [
    "card", "cards", "credit", "rewards", "reward", "visa", "mastercard", "signature", "infinite", "cash", "back", "the", "by", "and", "with", "one", "bank", "of", "account", "skymiles",
    "bonvoy", "rapid", "honors", "american",
];

fn words(s: &str) -> impl Iterator<Item = String> {
    // "U.S. Bank" and "Cash+" as one word each.
    let s = s.to_lowercase().replace(['.', '\u{ae}', '\u{2122}'], "").replace("american express", "amex").replace("bofa", "bank of america").replace("world elite", "").replace("world legend", "").replace("world mastercard", "").replace('+', " plus");
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect::<Vec<_>>().into_iter()
}

/// Which known card this is, going by its names: the one with exactly the telling words in them. "Delta Gold" isn't the Gold
/// Card, and a name two cards share is neither.
pub fn guess<'a>(catalog: &'a Catalog, names: &str) -> Option<&'a str> {
    let said: BTreeSet<String> = words(names).collect();
    // "Bank of America" and "Capital One" by the word that's theirs.
    let banks = |issuer: &str| words(issuer).filter(|w| !["bank", "of", "one", "electronic", "first", "financial", "services"].contains(&w.as_str())).collect::<Vec<_>>();
    let here: Vec<&Known> = catalog.cards.iter().filter(|k| banks(&k.issuer).iter().all(|w| said.contains(w))).collect();
    let telling = |k: &Known, name: &str| -> BTreeSet<String> {
        let bank = banks(&k.issuer);
        words(name).filter(|w| !PLAIN.contains(&w.as_str()) && !bank.contains(w)).collect()
    };
    let every = |k: &Known| std::iter::once(&k.name).chain(&k.names).map(|n| telling(k, n)).collect::<Vec<_>>();
    let known: BTreeSet<String> = here.iter().flat_map(|k| every(k)).flatten().chain(["business".into()]).collect();
    let told: BTreeSet<String> = said.intersection(&known).cloned().collect();
    let fits: Vec<&&Known> = if told.is_empty() { here.iter().filter(|k| k.usual).collect() } else { here.iter().filter(|k| every(k).contains(&told)).collect() };
    match fits[..] {
        [k] => Some(&k.key),
        _ => None,
    }
}

/// A card you have, and what it earns. `rates` is None until you say.
#[derive(Serialize)]
pub struct Card {
    pub id: Uuid,
    pub name: String,
    pub preset: Option<String>,
    pub point_cents: f64,
    pub base: f64,
    pub rates: Option<Vec<Rate>>,
}

/// The credit cards you have now, in your order.
pub async fn cards(db: &mut PgConnection, cats: &[Category], catalog: &Catalog, presets: &[Preset]) -> sqlx::Result<Vec<Card>> {
    // What was set on its other copy counts, so changing which copy is shown loses nothing.
    let saved: std::collections::HashMap<Uuid, serde_json::Value> = sqlx::query_as::<_, (Uuid, serde_json::Value)>(
        "SELECT a.id, coalesce(a.card_rewards, (SELECT d.card_rewards FROM accounts d WHERE d.duplicate_of = a.id AND d.card_rewards IS NOT NULL LIMIT 1))
         FROM accounts a WHERE a.card_rewards IS NOT NULL OR EXISTS (SELECT 1 FROM accounts d WHERE d.duplicate_of = a.id AND d.card_rewards IS NOT NULL)",
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    let list = Account::visible(db).await?;
    Ok(list
        .into_iter()
        .filter(|a| a.account_type == "credit_card")
        .map(|a| {
            let name = a.name();
            let mine: Option<Saved> = saved.get(&a.id).and_then(|v| serde_json::from_value(v.clone()).ok());
            let key = match &mine {
                Some(s) => s.preset.clone(),
                None => guess(catalog, &format!("{name} {} {}", a.source_name, a.institution)).map(String::from),
            };
            let point_cents = mine.as_ref().map_or(1.0, |s| s.point_cents);
            if let Some(p) = presets.iter().find(|p| key.as_deref() == Some(p.key.as_str())) {
                return Card { id: a.id, name, preset: key, point_cents, base: p.base, rates: Some(p.rates.clone()) };
            }
            let (base, rates) = match mine {
                Some(s) if s.preset.is_none() => (s.base, Some(s.rates)),
                _ => (0.0, None),
            };
            // A category you deleted goes; a line that was only about it goes too.
            let rates = rates.map(|rs| {
                rs.into_iter()
                    .filter_map(|mut r| {
                        let had = !r.category_ids.is_empty();
                        r.category_ids.retain(|id| cats.iter().any(|c| c.id == *id && !c.archived));
                        (!had || !r.category_ids.is_empty()).then_some(r)
                    })
                    .collect()
            });
            Card { id: a.id, name, preset: None, point_cents, base, rates }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(id: i64, key: Option<&str>, name: &str, parents: &[i64]) -> Category {
        Category { id, key: key.map(String::from), name: name.into(), kind: "expense".into(), color: "#fff".into(), icon: None, archived: false, sort_order: 0, parent_ids: parents.to_vec() }
    }

    fn line(rate: f64, kinds: &[&str], at: &str) -> Line {
        Line { rate, kinds: kinds.iter().map(|k| k.to_string()).collect(), at: at.into(), limit: String::new(), from: None, until: None }
    }

    #[test]
    fn cards_are_known_by_name() {
        for (names, key) in [
            ("Amazon Prime Rewards Visa Signature (1111) Chase Bank", "us-chase-prime-visa"),
            ("CREDIT CARD Chase Sapphire Preferred Chase", "us-chase-sapphire-preferred"),
            ("Chase Freedom Unlimited (1111) Chase Bank", "us-chase-freedom-unlimited"),
            ("Savor (1111) Capital One", "us-capital-one-savor"),
            ("Venture X Capital One", "us-capital-one-venture-x"),
            ("Capital One Venture Card Capital One", "us-capital-one-venture"),
            ("VentureOne Capital One", "us-capital-one-ventureone"),
            ("Jo (1111) Discover Credit Card", "us-discover-it-cash-back"),
            ("Discover it Card Discover", "us-discover-it-cash-back"),
            ("Discover it Miles Discover", "us-discover-it-miles"),
            ("Robinhood Credit Card Robinhood", "us-robinhood-gold-card"),
            ("American Express Gold Card American Express", "us-amex-gold"),
            ("Delta SkyMiles Gold Card American Express", "us-amex-delta-skymiles-gold"),
            ("Citi Double Cash Card Citibank Citi", "us-citi-double-cash"),
            ("Citi Strata Elite Citi", "us-citi-strata-elite"),
            ("Citi Strata Card Citi", "us-citi-strata"),
            ("Apple Card Apple", "us-apple-card"),
            ("U.S. Bank Altitude Go U.S. Bank", "us-us-bank-altitude-go"),
            ("Customized Cash Rewards Visa Signature Bank of America", "us-bank-of-america-customized-cash-rewards"),
        ] {
            assert_eq!(guess(&BUILT_IN, names), Some(key), "{names}");
        }
        for names in ["U.S. Bank Visa Card U.S. Bank", "Freedom Chase", "Credit Card Chase", "Visa Card Corner Credit Union", "Gold Card Corner Credit Union"] {
            assert_eq!(guess(&BUILT_IN, names), None, "{names}");
        }
    }

    #[test]
    fn rates_land_on_your_categories() {
        // The built-in ones: gas is only part of Transportation.
        let built_in = [cat(1, Some("dining"), "Dining", &[]), cat(2, Some("transportation"), "Transportation", &[]), cat(3, Some("housing"), "Housing & Utilities", &[])];
        let places = |r: Vec<Rate>| r.into_iter().map(|r| (r.category_ids, r.at)).collect::<Vec<_>>();
        assert_eq!(places(lines(&line(3.0, &["dining", "gas", "ev_charging"], ""), &built_in)), [(vec![1], String::new()), (vec![2], "Gas stations, EV charging".into())]);
        assert_eq!(places(lines(&line(5.0, &["utilities"], ""), &built_in)), [(vec![3], "Utilities".into())]);
        assert_eq!(places(lines(&line(5.0, &["office_supplies"], ""), &built_in)), [(vec![], "Office supplies".into())]);
        // Yours: one under another isn't listed twice, and "Barber" isn't a bar.
        let own = [cat(1, None, "Activity", &[]), cat(2, None, "Movie", &[1]), cat(3, None, "Gas", &[]), cat(4, None, "Barber", &[])];
        assert_eq!(places(lines(&line(3.0, &["entertainment", "gas", "dining"], ""), &own)), [(vec![1, 3], String::new()), (vec![], "Restaurants".into())], "shown even without a category for it");
    }

    #[test]
    fn a_broken_catalog_is_not_taken() {
        let good = include_str!("cards.json");
        assert!(read(good).is_some());
        assert!(read("<html>").is_none());
        assert!(read(r#"{"as_of": "2030-01-01", "cards": []}"#).is_none());
        let mut c = BUILT_IN.clone();
        c.cards[0].base = 900.0;
        assert!(read(&serde_json::to_string(&c).unwrap()).is_none());
        // Every kind in it is one that has a place, but for business ones.
        for k in BUILT_IN.cards.iter().filter(|k| !k.name.contains("Business") && !k.name.contains("Ink")).flat_map(|k| &k.rates).flat_map(|r| &r.kinds) {
            assert!(KINDS.iter().any(|x| x.id == k) || ["advertising", "shipping", "software_cloud", "office_supplies"].contains(&k.as_str()), "{k}");
        }
    }
}
