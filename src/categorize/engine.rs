//! Pure classification: transfer matching, then categorization (your rules,
//! merchant memory, confirmed income sources, built-in keywords), then the
//! transaction kind. No database access, so it is unit tested directly.

use chrono::NaiveDate;
use regex::{Regex, RegexBuilder};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::defaults;

pub const TRANSFER_WINDOW_DAYS: i64 = 4;
pub const CASH: [&str; 3] = ["checking", "savings", "hysa"];
pub const LIABILITY: [&str; 2] = ["credit_card", "loan"];
pub const INVEST: [&str; 3] = ["brokerage", "retirement", "hsa"];

#[derive(Clone, Debug)]
pub struct CategoryInfo {
    pub id: i64,
    pub key: Option<String>,
    pub kind: String,
    /// Archived: kept on past transactions, never given to new ones.
    pub archived: bool,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: i64,
    pub priority: i32,
    pub field: String,
    pub match_: String,
    pub pattern: String,
    pub account_id: Option<Uuid>,
    pub amount_min_cents: Option<i64>,
    pub amount_max_cents: Option<i64>,
    pub set_category_id: i64,
    /// Filed under these too; the money counts in set_category_id only.
    pub also: Vec<i64>,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct Txn {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_type: String,
    pub amount_cents: i64,
    pub posted_date: NaiveDate,
    pub description_raw: String,
    pub payee_normalized: String,
    pub memo: Option<String>,
    pub category_id: Option<i64>,
    /// The other categories it's filed under. Yours when it's locked, otherwise its rule's.
    pub also: Vec<i64>,
    pub category_locked: bool,
    pub transfer_group_id: Option<Uuid>,
    /// The kind of each line's category, when you split it.
    pub splits: Vec<String>,
    /// Just arrived (or you asked for it to be sorted again), so merchant memory may file it. It never files the ones
    /// already waiting for you.
    pub fresh: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Classification {
    pub category_id: Option<i64>,
    pub also: Vec<i64>,
    pub kind: String,
    pub transfer_group_id: Option<Uuid>,
    pub via: &'static str,
    pub rule_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub category_id: Option<i64>,
    pub via: &'static str,
    pub rule_id: Option<i64>,
}

/// memory: payee -> category you last chose by hand. income_sources: payee -> category for confirmed payers.
#[derive(Default)]
pub struct Context {
    pub categories: HashMap<i64, CategoryInfo>,
    pub category_id_by_key: HashMap<String, i64>,
    /// In the order they're tried: by priority, then "always use this for" one merchant before broader ones, then oldest.
    pub rules: Vec<Rule>,
    pub regexes: HashMap<i64, Option<Regex>>,
    pub memory: HashMap<String, i64>,
    pub income_sources: HashMap<String, i64>,
    /// A rule as it was before it was changed, turned off or deleted: what it filed is sorted again.
    pub released: Option<Rule>,
    /// Your cards, savings and investment accounts: money sent to one before its own history starts has no other half to
    /// pair with, but it's still yours.
    pub own: Vec<OwnAccount>,
}

#[derive(Clone, Debug)]
pub struct OwnAccount {
    pub id: Uuid,
    pub institution: String,
    pub card: bool,
    /// Its oldest transaction.
    pub since: NaiveDate,
}

impl Context {
    pub fn new(
        categories: HashMap<i64, CategoryInfo>,
        mut rules: Vec<Rule>,
        memory: HashMap<String, i64>,
        income_sources: HashMap<String, i64>,
    ) -> Self {
        // Built-in matching (keywords, transfers) only files into categories that aren't archived.
        let category_id_by_key = categories.values().filter(|c| !c.archived).filter_map(|c| c.key.clone().map(|k| (k, c.id))).collect();
        rules.sort_by_key(|r| (r.priority, !(r.field == "payee" && r.match_ == "equals"), r.id));
        let regexes = rules.iter().filter(|r| r.match_ == "regex").map(|r| (r.id, compile(&r.pattern))).collect();
        Context { categories, category_id_by_key, rules, regexes, memory, income_sources, released: None, own: vec![] }
    }
}

impl Context {
    /// A category new transactions can be filed into: it exists and isn't archived.
    fn usable(&self, id: i64) -> bool {
        self.categories.get(&id).is_some_and(|c| !c.archived)
    }

    /// The other categories a rule files this one under: of the main one's kind. An archived one takes nothing new,
    /// but what's already in it stays.
    fn also(&self, rule_id: Option<i64>, t: &Txn) -> Vec<i64> {
        let Some(r) = self.rules.iter().find(|r| Some(r.id) == rule_id) else { return vec![] };
        let Some(main) = self.categories.get(&r.set_category_id) else { return vec![] };
        let fits = |id: &i64| *id != main.id && self.categories.get(id).is_some_and(|c| c.kind == main.kind && (!c.archived || t.also.contains(id)));
        r.also.iter().copied().filter(fits).collect()
    }
}

fn is_in(list: &[&str], v: &str) -> bool {
    list.contains(&v)
}

pub fn rule_text(t: &Txn, field: &str) -> String {
    match field {
        "payee" => t.payee_normalized.clone(),
        "memo" => t.memo.clone().unwrap_or_default().to_uppercase(),
        _ => t.description_raw.to_uppercase(),
    }
}

/// Rust's regex engine runs in linear time, so a rule can never hang a sync.
pub fn compile(pattern: &str) -> Option<Regex> {
    if pattern.chars().count() > 200 {
        return None;
    }
    RegexBuilder::new(pattern).case_insensitive(true).size_limit(1 << 20).build().ok()
}

/// None when the pattern is a valid regex, otherwise why not.
pub fn validate_regex(pattern: &str) -> Option<String> {
    if pattern.chars().count() > 200 {
        return Some("Pattern is too long (200 characters max)".into());
    }
    match RegexBuilder::new(pattern).size_limit(1 << 20).build() {
        Ok(_) => None,
        Err(e) => Some(format!("That regex isn't valid ({})", e.to_string().lines().last().unwrap_or("").trim().trim_start_matches("error: "))),
    }
}

pub fn rule_matches(r: &Rule, t: &Txn, regexes: &HashMap<i64, Option<Regex>>) -> bool {
    if !r.enabled {
        return false;
    }
    if let Some(a) = r.account_id
        && a != t.account_id {
            return false;
        }
    let abs = t.amount_cents.abs();
    if r.amount_min_cents.is_some_and(|m| abs < m) || r.amount_max_cents.is_some_and(|m| abs > m) {
        return false;
    }
    let text = rule_text(t, &r.field);
    let pattern = r.pattern.trim().to_uppercase();
    match r.match_.as_str() {
        "equals" => text == pattern,
        "starts_with" => text.starts_with(&pattern),
        "contains" => !pattern.is_empty() && text.contains(&pattern),
        "regex" => match regexes.get(&r.id) {
            Some(Some(re)) => re.is_match(&text),
            Some(None) => false,
            None => compile(&r.pattern).is_some_and(|re| re.is_match(&text)),
        },
        _ => false,
    }
}

/// Pairs money moving between your own accounts: opposite amounts within 4
/// days, plus a transfer word, a card/loan payment shape, or a contribution
/// to an investment/HSA account. Closest dates pair first; each pairs once.
/// `kept` says which transactions keep their category (locked, or filed under an archived one).
pub fn find_transfer_pairs(txns: &[Txn], is_transfer_category: &dyn Fn(Option<i64>) -> bool, kept: &dyn Fn(&Txn) -> bool) -> Vec<(Uuid, Uuid)> {
    let eligible: Vec<&Txn> = txns
        .iter()
        .filter(|t| t.amount_cents != 0 && t.splits.is_empty())
        // A trade only happens to cost what some deposit was; it isn't where that money went.
        .filter(|t| !(is_in(&INVEST, &t.account_type) && defaults::TRADE.is_match(&t.description_raw.to_uppercase())))
        .filter(|t| !kept(t) || is_transfer_category(t.category_id))
        .collect();
    let mut ins: HashMap<i64, Vec<&Txn>> = HashMap::new();
    for t in eligible.iter().filter(|t| t.amount_cents > 0) {
        ins.entry(t.amount_cents).or_default().push(t);
    }
    let mut cands: Vec<(&Txn, &Txn, i64)> = vec![];
    for a in eligible.iter().filter(|t| t.amount_cents < 0) {
        let Some(list) = ins.get(&(-a.amount_cents)) else { continue };
        for b in list {
            if a.account_id == b.account_id {
                continue;
            }
            let gap = (a.posted_date - b.posted_date).num_days().abs();
            if gap > TRANSFER_WINDOW_DAYS {
                continue;
            }
            let words = defaults::TRANSFER_WORDS.is_match(&a.description_raw.to_uppercase())
                || defaults::TRANSFER_WORDS.is_match(&b.description_raw.to_uppercase());
            let payment_shape = is_in(&CASH, &a.account_type) && is_in(&LIABILITY, &b.account_type);
            let contribution = is_in(&INVEST, &a.account_type) || is_in(&INVEST, &b.account_type);
            let both_locked = is_transfer_category(a.category_id) && is_transfer_category(b.category_id);
            if words || payment_shape || contribution || both_locked {
                cands.push((a, b, gap));
            }
        }
    }
    cands.sort_by_key(|x| (x.2, x.0.id.to_string()));
    let mut used = HashSet::new();
    let mut out = vec![];
    for (a, b, _) in cands {
        if used.contains(&a.id) || used.contains(&b.id) {
            continue;
        }
        used.insert(a.id);
        used.insert(b.id);
        out.push((a.id, b.id));
    }
    out
}

/// What a transaction counts as. `description` only matters without a category.
pub fn derive_kind(cat: Option<&CategoryInfo>, amount_cents: i64, account_type: &str, description: &str) -> String {
    if let Some(c) = cat {
        match c.kind.as_str() {
            "transfer" => return "transfer".into(),
            "income" => return if c.key.as_deref() == Some("interest") { "interest" } else { "income" }.into(),
            "expense" => {
                if amount_cents > 0 {
                    return "refund".into();
                }
                return "expense".into();
            }
            _ => {}
        }
    }
    // Paying into a loan moves your own money; it isn't income.
    if account_type == "loan" && amount_cents > 0 {
        return "transfer".into();
    }
    // Nor is anything arriving on a card: it's you paying it off (the withdrawal may be older than the checking history,
    // so there's nothing to pair it with) or a merchant giving money back.
    if account_type == "credit_card" && amount_cents > 0 {
        return if defaults::CARD_PAYMENT.is_match(&description.to_uppercase()) { "transfer" } else { "refund" }.into();
    }
    // An HSA also pays medical bills, so money out is spending unless it buys a fund.
    // Money in is a contribution or a trade (interest gets its own category first).
    if is_in(&INVEST, account_type) && (account_type != "hsa" || amount_cents > 0 || defaults::SECURITY.is_match(&description.to_uppercase()) || defaults::TRADE.is_match(&description.to_uppercase())) {
        return "investment".into();
    }
    // Nor is a refund, or money from an account of yours that isn't linked.
    if amount_cents > 0
        && is_in(&CASH, account_type)
        && let Some(kind) = defaults::not_income(&description.to_uppercase())
    {
        return kind.into();
    }
    if amount_cents > 0 { "income" } else { "expense" }.into()
}

/// Money out of a bank account to a card, savings or investment account of yours, from before that account's history starts.
fn sent_to_own(t: &Txn, ctx: &Context) -> bool {
    if t.amount_cents >= 0 || !is_in(&CASH, &t.account_type) {
        return false;
    }
    let text = t.description_raw.to_uppercase();
    let (to_card, moved) = (defaults::TO_A_CARD.is_match(&text), defaults::MOVED.is_match(&text));
    (to_card || moved)
        && ctx.own.iter().any(|o| {
            o.id != t.account_id
                && t.posted_date < o.since + chrono::Duration::days(TRANSFER_WINDOW_DAYS)
                && (if o.card { to_card } else { moved && !to_card })
                && crate::sync::dedupe::names_institution(&text, &o.institution)
        })
}

/// The category for one transaction that is not a transfer and not locked.
pub fn categorize(t: &Txn, ctx: &Context) -> Pick {
    for r in &ctx.rules {
        if rule_matches(r, t, &ctx.regexes) && ctx.usable(r.set_category_id) {
            return Pick { category_id: Some(r.set_category_id), via: "rule", rule_id: Some(r.id) };
        }
    }
    // Merchant memory sorts new transactions. It never moves what's already sorted, or files what's waiting for you:
    // changing one purchase's category says nothing about the others.
    let let_go = ctx.released.as_ref().filter(|r| Some(r.set_category_id) == t.category_id && rule_matches(r, t, &HashMap::new())).map(|r| r.set_category_id);
    let sorted = t.category_id.filter(|&c| let_go.is_none() && ctx.categories.get(&c).is_some_and(|c| !c.archived && c.kind != "transfer"));
    if let Some(&remembered) = ctx.memory.get(&t.payee_normalized)
        && ctx.usable(remembered) {
            if sorted.is_some() {
                return Pick { category_id: sorted, via: "memory", rule_id: None };
            }
            if t.fresh || let_go.is_some_and(|c| c != remembered) {
                return Pick { category_id: Some(remembered), via: "memory", rule_id: None };
            }
        }
    if let Some(&source) = ctx.income_sources.get(&t.payee_normalized)
        && t.amount_cents > 0 && is_in(&CASH, &t.account_type) && ctx.usable(source) {
            return Pick { category_id: Some(source), via: "income", rule_id: None };
        }
    let text = format!("{} {}", t.payee_normalized, t.description_raw.to_uppercase());
    let mut key: Option<&str> = None;
    if t.amount_cents > 0 {
        if defaults::DIVIDEND.is_match(&text) {
            key = Some("dividends");
        } else if defaults::INTEREST.is_match(&text) {
            key = Some("interest");
        } else if defaults::PAYROLL.is_match(&text) && is_in(&CASH, &t.account_type) {
            key = Some("paycheck");
        }
    }
    // A trade is named after what was bought, not where: Verizon stock isn't a phone bill.
    if key.is_none() && is_in(&INVEST, &t.account_type) && defaults::TRADE.is_match(&t.description_raw.to_uppercase()) {
        return Pick { category_id: None, via: "none", rule_id: None };
    }
    if key.is_none() && is_in(&CASH, &t.account_type) && defaults::BROKERS.is_match(&t.description_raw.to_uppercase()) {
        key = Some("transfer");
    }
    // Card refunds keep the merchant's expense category.
    let known = key.is_some();
    let key = key.or_else(|| defaults::keyword_category(&text));
    let key = key.or_else(|| sent_to_own(t, ctx).then_some("transfer"));
    // What's already sorted stays where it is, unless it turns out to be your own money moving.
    if sorted.is_some() && !known && key != Some("transfer") {
        return Pick { category_id: sorted, via: "kept", rule_id: None };
    }
    match key.and_then(|k| ctx.category_id_by_key.get(k)) {
        Some(&id) => Pick { category_id: Some(id), via: "default", rule_id: None },
        None => Pick { category_id: None, via: "none", rule_id: None },
    }
}

/// Classifies a batch (a sync window plus a few days around it, so both sides of a transfer are present).
pub fn classify_batch(txns: &[Txn], ctx: &Context, new_group_id: &mut dyn FnMut() -> Uuid) -> HashMap<Uuid, Classification> {
    let transfer_cat = ctx.category_id_by_key.get("transfer").copied();
    let is_transfer = |id: Option<i64>| id.and_then(|i| ctx.categories.get(&i)).is_some_and(|c| c.kind == "transfer");
    // Past transactions keep an archived category; only new ones stop getting it.
    let kept = |t: &Txn| t.category_locked || t.category_id.and_then(|i| ctx.categories.get(&i)).is_some_and(|c| c.archived);
    let mut out = HashMap::new();
    let by_id: HashMap<Uuid, &Txn> = txns.iter().map(|t| (t.id, t)).collect();
    for (a_id, b_id) in find_transfer_pairs(txns, &is_transfer, &kept) {
        let (a, b) = (by_id[&a_id], by_id[&b_id]);
        let group = match (a.transfer_group_id, b.transfer_group_id) {
            (Some(x), Some(y)) if x == y => x,
            _ => new_group_id(),
        };
        for t in [a, b] {
            out.insert(
                t.id,
                Classification {
                    category_id: if kept(t) { t.category_id } else { transfer_cat },
                    also: if kept(t) { t.also.clone() } else { vec![] },
                    kind: "transfer".into(),
                    transfer_group_id: Some(group),
                    via: if kept(t) { "locked" } else { "transfer" },
                    rule_id: None,
                },
            );
        }
    }
    for t in txns {
        if out.contains_key(&t.id) {
            continue;
        }
        if kept(t) || !t.splits.is_empty() {
            let cat = t.category_id.and_then(|i| ctx.categories.get(&i));
            let (kind, transfer) = if t.splits.is_empty() {
                (derive_kind(cat, t.amount_cents, &t.account_type, &t.description_raw), cat.is_some_and(|c| c.kind == "transfer"))
            } else {
                let kind = crate::ledger::edits::split_kind(t.amount_cents, t.splits.iter().map(String::as_str));
                (kind.to_string(), kind == "transfer")
            };
            let group = if transfer { t.transfer_group_id } else { None };
            // A hand-set row a rule agrees with still counts as one of its matches ("Always use this").
            let rule_id = ctx.rules.iter().find(|r| Some(r.set_category_id) == t.category_id && rule_matches(r, t, &ctx.regexes)).map(|r| r.id);
            out.insert(t.id, Classification { category_id: t.category_id, also: t.also.clone(), kind, transfer_group_id: group, via: "locked", rule_id });
            continue;
        }
        let p = categorize(t, ctx);
        let cat = p.category_id.and_then(|i| ctx.categories.get(&i));
        out.insert(
            t.id,
            Classification {
                category_id: p.category_id,
                also: ctx.also(p.rule_id, t),
                kind: derive_kind(cat, t.amount_cents, &t.account_type, &t.description_raw),
                transfer_group_id: None,
                via: p.via,
                rule_id: p.rule_id,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn trades_contributions_and_loan_payments_are_not_income() {
        let kind = |cents, account, text| super::derive_kind(None, cents, account, text);
        assert_eq!(kind(941_375, "hsa", "VANGUARD S&P 500 ETF"), "investment");
        assert_eq!(kind(-2_595, "hsa", "VANGUARD S&P 500 ETF"), "investment");
        assert_eq!(kind(75_000, "hsa", "12/15/2026 Payroll Deduction"), "investment");
        assert_eq!(kind(-4_000, "hsa", "CVS PHARMACY"), "expense");
        assert_eq!(kind(4_299, "loan", "09/19/2033"), "transfer");
        assert_eq!(kind(300_000, "savings", "Acme Payroll"), "income");
        assert_eq!(kind(4_250, "checking", "Target Refund"), "refund");
        assert_eq!(kind(4_250, "checking", "POS RETURN CORNER SHOP"), "refund");
        assert_eq!(kind(50_000, "checking", "Transfer from Ally Savings"), "transfer");
        assert_eq!(kind(50_000, "savings", "ONLINE TRANSFER REF 123"), "transfer");
        assert_eq!(kind(50_000, "checking", "TRANSFER FROM XXXX1234"), "transfer");
        for pay in ["Transfer from Acme LLC", "Zelle transfer from checking 12", "IRS TREAS 310 TAX REFUND", "Mobile deposit"] {
            assert_eq!(kind(50_000, "checking", pay), "income", "{pay}");
        }
        assert_eq!(kind(50_000, "credit_card", "AUTOMATIC PAYMENT - THANK"), "transfer");
        assert_eq!(kind(3_000, "credit_card", "CAPITAL ONE AUTOPAY PYMT"), "transfer");
        assert_eq!(kind(20_000, "credit_card", "AMAZON MKTPLACE PMTS"), "refund");
        assert!(super::defaults::INTEREST.is_match("BANK INT 111626-121526 SCHWAB BANK"));
    }

    use super::*;

    fn cats() -> HashMap<i64, CategoryInfo> {
        [(1, "dining", "expense"), (2, "transfer", "transfer"), (3, "paycheck", "income"), (4, "shopping", "expense")]
            .into_iter()
            .map(|(id, key, kind)| (id, CategoryInfo { id, key: Some(key.into()), kind: kind.into(), archived: false }))
            .collect()
    }

    fn txn(account: u128, kind: &str, cents: i64, day: u32, desc: &str) -> Txn {
        Txn {
            id: Uuid::new_v4(),
            account_id: Uuid::from_u128(account),
            account_type: kind.into(),
            amount_cents: cents,
            posted_date: NaiveDate::from_ymd_opt(2026, 10, day).unwrap(),
            description_raw: desc.into(),
            payee_normalized: super::super::payees::normalize(desc),
            memo: None,
            category_id: None,
            also: vec![],
            category_locked: false,
            transfer_group_id: None,
            splits: vec![],
            fresh: true,
        }
    }

    #[test]
    fn pairs_card_payments_as_transfers_and_categorizes_the_rest() {
        let ctx = Context::new(cats(), vec![], HashMap::new(), HashMap::new());
        let pay = txn(1, "checking", -50_000, 20, "CHASE CREDIT CRD AUTOPAY");
        let card = txn(2, "credit_card", 50_000, 21, "PAYMENT THANK YOU");
        let coffee = txn(2, "credit_card", -650, 21, "STARBUCKS STORE 0421");
        let wage = txn(1, "checking", 300_000, 15, "ACME CORP PAYROLL PPD");
        let out = classify_batch(&[pay.clone(), card.clone(), coffee.clone(), wage.clone()], &ctx, &mut Uuid::new_v4);
        assert_eq!(out[&pay.id].kind, "transfer");
        assert_eq!(out[&card.id].kind, "transfer");
        assert_eq!(out[&pay.id].transfer_group_id, out[&card.id].transfer_group_id);
        assert_eq!(out[&coffee.id].category_id, Some(1));
        assert_eq!(out[&coffee.id].kind, "expense");
        assert_eq!(out[&wage.id].category_id, Some(3));
        assert_eq!(out[&wage.id].kind, "income");
    }

    #[test]
    fn money_sent_to_your_own_account_before_its_history_starts_is_a_transfer() {
        let mut ctx = Context::new(cats(), vec![], HashMap::new(), HashMap::new());
        let own = |n: u128, institution: &str, card: bool, day: u32| OwnAccount { id: Uuid::from_u128(n), institution: institution.into(), card, since: NaiveDate::from_ymd_opt(2026, 10, day).unwrap() };
        ctx.own = vec![own(2, "Discover", true, 20), own(3, "Wealthfront", false, 20), own(4, "First Bank", false, 20)];
        let kind = |cents: i64, day: u32, desc: &str| {
            let t = txn(1, "checking", cents, day, desc);
            classify_batch(std::slice::from_ref(&t), &ctx, &mut Uuid::new_v4)[&t.id].kind.clone()
        };
        assert_eq!(kind(-50_000, 5, "DISCOVER CREDIT CRD AUTOPAY"), "transfer");
        assert_eq!(kind(-50_000, 5, "WEALTHFRONT EDI TRANSFER"), "transfer");
        assert_eq!(kind(-50_000, 5, "CITI CREDIT CRD AUTOPAY"), "expense", "a card that isn't linked is the only record of that spending");
        assert_eq!(kind(-50_000, 28, "DISCOVER CREDIT CRD AUTOPAY"), "expense", "the card's own history would show it");
        assert_eq!(kind(-50_000, 5, "FIRST AVENUE TRANSFER"), "expense");
    }

    #[test]
    fn your_rules_win_over_keywords_and_locked_categories_stay() {
        let rule = Rule {
            id: 9, priority: 100, field: "payee".into(), match_: "contains".into(), pattern: "STARBUCKS".into(), account_id: None,
            amount_min_cents: None, amount_max_cents: None, set_category_id: 4, also: vec![], enabled: true,
        };
        let ctx = Context::new(cats(), vec![rule], HashMap::new(), HashMap::new());
        let coffee = txn(2, "credit_card", -650, 21, "STARBUCKS STORE 0421");
        let mut locked = txn(2, "credit_card", -650, 22, "STARBUCKS STORE 0421");
        locked.category_id = Some(1);
        locked.category_locked = true;
        let out = classify_batch(&[coffee.clone(), locked.clone()], &ctx, &mut Uuid::new_v4);
        assert_eq!(out[&coffee.id].category_id, Some(4));
        assert_eq!(out[&coffee.id].rule_id, Some(9));
        assert_eq!(out[&locked.id].category_id, Some(1));
    }

    #[test]
    fn a_rules_other_categories_go_on_what_it_files_and_nothing_else() {
        let mut cats = cats();
        cats.insert(5, CategoryInfo { id: 5, key: None, kind: "expense".into(), archived: true });
        let rule = Rule {
            id: 9, priority: 100, field: "payee".into(), match_: "contains".into(), pattern: "STARBUCKS".into(), account_id: None,
            amount_min_cents: None, amount_max_cents: None, set_category_id: 4, also: vec![1, 3, 4, 5], enabled: true,
        };
        let ctx = Context::new(cats, vec![rule], HashMap::new(), HashMap::new());
        let new = txn(2, "credit_card", -650, 21, "STARBUCKS STORE 0421");
        let mut before = txn(2, "credit_card", -650, 21, "STARBUCKS STORE 0421");
        before.also = vec![5];
        let mut yours = txn(2, "credit_card", -650, 22, "STARBUCKS STORE 0421");
        (yours.category_id, yours.category_locked) = (Some(4), true);
        let mut left = txn(2, "credit_card", -900, 22, "CORNER SHOP");
        left.also = vec![1];
        let out = classify_batch(&[new.clone(), before.clone(), yours.clone(), left.clone()], &ctx, &mut Uuid::new_v4);
        assert_eq!(out[&new.id].also, [1], "not income, the main one again, or an archived one");
        assert_eq!(out[&before.id].also, [1, 5], "what's already in an archived one stays");
        assert!(out[&yours.id].also.is_empty(), "one you filed yourself is left alone");
        assert!(out[&left.id].also.is_empty(), "no rule files it any more");
    }

    #[test]
    fn regex_rules_are_validated() {
        assert!(validate_regex("^AMZN|AMAZON").is_none());
        assert!(validate_regex("(unclosed").is_some());
        assert!(validate_regex(&"a".repeat(201)).is_some());
    }
}
