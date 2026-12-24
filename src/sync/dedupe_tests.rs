//! Tests for the duplicate-account matcher.

use super::*;

fn c(conn: u8, inst: &str, name: &str, t: &str) -> Candidate {
    Candidate {
        id: Uuid::new_v4(),
        connection_id: Some(Uuid::from_u128(conn as u128)),
        is_manual: false,
        institution: inst.into(),
        source_name: name.into(),
        account_type: t.into(),
        created_at: Utc::now(),
        ..Default::default()
    }
}

fn with_balance(c: Candidate, cents: i64) -> Candidate {
    Candidate { balance: Some(cents), ..c }
}

fn base_name(institution: &str, name: &str) -> String {
    name_words(institution, name).join(" ")
}

#[test]
fn reads_last_four_digits_and_base_names() {
    assert_eq!(last4("Checking (6105)", None).as_deref(), Some("6105"));
    assert_eq!(last4("Robinhood Credit Card **6109 (6109)", None).as_deref(), Some("6109"));
    assert_eq!(last4("Visa ...1234", None).as_deref(), Some("1234"));
    assert_eq!(last4("Robinhood Roth IRA", Some("6108")).as_deref(), Some("6108"));
    assert_eq!(last4("Robinhood Roth IRA", None), None);
    assert_eq!(base_name("Robinhood", "Robinhood Credit Card **6109 (6109)"), "credit card");
    assert_eq!(base_name("Robinhood", "Robinhood Credit Card"), "credit card");
    assert_eq!(base_name("Robinhood", "Crypto (6110)"), "crypto");
    assert!(same_institution("Robinhood", "Robinhood Markets"));
    assert!(!same_institution("Chase", "Charles Schwab"));
}

#[test]
fn the_robinhood_accounts_from_both_sources_pair_up() {
    let simplefin = [
        ("Checking (6105)", "checking"),
        ("Crypto (6110)", "brokerage"),
        ("Robinhood Credit Card **6109 (6109)", "credit_card"),
        ("Robinhood Roth IRA (6108)", "retirement"),
        ("Robinhood individual (6107)", "brokerage"),
        ("Robinhood traditional IRA (6103)", "retirement"),
        ("Savings (6102)", "savings"),
    ];
    let plaid = [
        ("Robinhood Checking", "checking"),
        ("Robinhood Crypto", "brokerage"),
        ("Robinhood Credit Card", "credit_card"),
        ("Robinhood Roth IRA", "retirement"),
        ("Robinhood individual", "brokerage"),
        ("Robinhood traditional IRA", "retirement"),
        ("Robinhood Savings", "savings"),
    ];
    let mut all: Vec<Candidate> = simplefin.iter().map(|(n, t)| Candidate { holdings: 3, ..c(1, "Robinhood", n, t) }).collect();
    all.extend(plaid.iter().map(|(n, t)| c(2, "Robinhood", n, t)));
    let pairs = find(&all);
    assert_eq!(pairs.len(), 7, "every account paired once");
    for (dup, kept) in &pairs {
        let (d, k) = (all.iter().find(|a| a.id == *dup).unwrap(), all.iter().find(|a| a.id == *kept).unwrap());
        assert_eq!(base_name("Robinhood", &d.source_name), base_name("Robinhood", &k.source_name));
        assert_eq!(k.connection_id, Some(Uuid::from_u128(1)), "the copy with holdings is kept");
    }
}

#[test]
fn different_accounts_are_never_paired() {
    // Same connection: two real cards.
    assert!(find(&[c(1, "Chase", "Freedom (1111)", "credit_card"), c(1, "Chase", "Freedom (1111)", "credit_card")]).is_empty());
    // Different last four.
    assert!(find(&[c(1, "Chase", "Card (1111)", "credit_card"), c(2, "Chase", "Card (2222)", "credit_card")]).is_empty());
    // Different kinds of account.
    assert!(find(&[c(1, "Schwab", "Schwab (1111)", "checking"), c(2, "Schwab", "Schwab (1111)", "brokerage")]).is_empty());
    // Different institutions.
    assert!(find(&[c(1, "Chase", "Checking (1111)", "checking"), c(2, "Capital One", "Checking (1111)", "checking")]).is_empty());
    // Ambiguous: two checking accounts on one side, a plain "Checking" on the other.
    assert!(find(&[c(1, "Ally", "Checking (1111)", "checking"), c(1, "Ally", "Checking (2222)", "checking"), c(2, "Ally", "Checking", "checking")]).is_empty());
    // Nothing left of the name to compare.
    assert!(find(&[c(1, "Ally", "Ally", "savings"), c(2, "Ally", "Ally Bank", "savings")]).is_empty());
}

#[test]
fn a_synced_copy_beats_a_manual_one() {
    let manual = Candidate { is_manual: true, connection_id: None, holdings: 9, ..c(0, "HealthEquity", "HealthEquity HSA (1234)", "hsa") };
    let synced = c(1, "HealthEquity", "HSA (1234)", "hsa");
    assert_eq!(find(&[manual.clone(), synced.clone()]), vec![(manual.id, synced.id)]);
}

#[test]
fn plaids_generic_fidelity_names_still_pair_by_balance() {
    // What happened: Plaid calls both Fidelity accounts "Investment" and sends no digits
    // that were kept; SimpleFIN has them with their real names a day older.
    let tod = Candidate { holdings: 23, ..with_balance(c(1, "Fidelity Investments", "Individual - TOD (6106)", "brokerage"), 7_010_050) };
    let rsp = Candidate { holdings: 3, ..with_balance(c(1, "Fidelity Investments", "ACME MOTORS RSP (6101)", "brokerage"), 51_020) };
    let p_tod = with_balance(c(2, "Fidelity", "Investment", "brokerage"), 7_190_025);
    let p_401k = with_balance(c(2, "Fidelity", "Investment", "retirement"), 51_740);
    let mut pairs = find(&[tod.clone(), rsp.clone(), p_tod.clone(), p_401k.clone()]);
    pairs.sort();
    let mut want = vec![(p_tod.id, tod.id), (p_401k.id, rsp.id)];
    want.sort();
    assert_eq!(pairs, want, "each Plaid copy is hidden behind the SimpleFIN one with holdings");
}

#[test]
fn a_mask_holdings_or_shared_transactions_beat_names() {
    let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    // Plaid's mask matches the digits in SimpleFIN's name, even with nothing else alike.
    let a = c(1, "Chase Bank", "Sapphire Preferred (6113)", "credit_card");
    let b = Candidate { mask: Some("6113".into()), ..c(2, "Chase", "CREDIT CARD", "credit_card") };
    assert_eq!(evidence(&a, &b), Some(Evidence::Strong));
    // The same positions in the same amounts.
    let pos = vec![("VOO".to_string(), 10.5), ("AMD".to_string(), 17.0), ("NVDA".to_string(), 27.0)];
    let a = Candidate { positions: pos.clone(), ..c(1, "Vanguard", "Brokerage", "brokerage") };
    let b = Candidate { positions: pos[..2].to_vec(), ..c(2, "Vanguard Group", "Joint Account", "brokerage") };
    assert_eq!(evidence(&a, &b), Some(Evidence::Strong));
    // Nothing in common rules a pair out, even with the same name and balance.
    let a = with_balance(Candidate { positions: pos[..2].to_vec(), ..c(1, "Vanguard", "Brokerage", "brokerage") }, 100_000);
    let b = with_balance(Candidate { positions: vec![("TSLA".into(), 1.0), ("AAPL".into(), 2.0)], ..c(2, "Vanguard", "Brokerage", "brokerage") }, 100_000);
    assert_eq!(evidence(&a, &b), None);
    // The same transactions a day apart.
    let txns = vec![(d("2026-12-01"), -1500), (d("2026-12-03"), -4299), (d("2026-12-09"), 250_000), (d("2026-12-10"), -899)];
    let shifted: Vec<_> = txns.iter().map(|(t, a)| (*t + chrono::Duration::days(1), *a)).collect();
    let a = Candidate { recent: txns, ..c(1, "Ally Bank", "Spending", "checking") };
    let b = Candidate { recent: shifted, ..c(2, "Ally", "Interest Checking", "checking") };
    assert_eq!(evidence(&a, &b), Some(Evidence::Strong));
}

#[test]
fn balance_matches_only_when_nothing_else_is_as_close() {
    // Two savings accounts with about the same balance: can't tell which is which.
    let a1 = with_balance(c(1, "Marcus", "Savings A", "savings"), 500_000);
    let a2 = with_balance(c(1, "Marcus", "Savings B", "savings"), 500_100);
    let b = with_balance(c(2, "Marcus by Goldman Sachs", "Online Savings", "savings"), 500_050);
    assert!(find(&[a1, a2, b]).is_empty());
    // Too far apart, zero, or a different sign.
    let x = with_balance(c(1, "Ally", "Savings", "savings"), 500_000);
    assert_eq!(evidence(&x, &with_balance(c(2, "Ally", "Money Market", "savings"), 400_000)), None);
    assert_eq!(evidence(&with_balance(c(1, "Ally", "A", "savings"), 0), &with_balance(c(2, "Ally", "B", "savings"), 0)), None);
    assert_eq!(evidence(&with_balance(c(1, "Ally", "A", "checking"), 5000), &with_balance(c(2, "Ally", "B", "checking"), -5000)), None);
    // A better match wins over a balance match.
    let named = c(2, "Ally", "Savings", "savings");
    let close = with_balance(c(2, "Ally", "Money Market", "savings"), 500_010);
    let pairs = find(&[x.clone(), named.clone(), close]);
    assert_eq!(pairs.len(), 1);
    assert!([(x.id, named.id), (named.id, x.id)].contains(&pairs[0]));
}

#[test]
fn institution_names_from_different_providers_agree() {
    assert!(same_institution("Fidelity", "Fidelity Investments"));
    assert!(same_institution("Amex", "American Express"));
    assert!(same_institution("Schwab", "Charles Schwab US"));
    assert!(same_institution("Chase", "JPMorgan Chase Bank, N.A."));
    assert!(same_institution("Bank of America", "Health Savings Account by Bank of America"));
    assert!(!same_institution("Capital One", "Credit One Bank"));
    assert!(!same_institution("Ally", "Marcus"));
    // An HSA's investments typed as brokerage by one provider.
    assert!(compatible("hsa", "brokerage"));
    assert!(!compatible("checking", "credit_card"));
}

// ---------------------------------------------------------------------------
// Scenarios: what SimpleFIN, Plaid and manual entry each send for real accounts
// at many kinds of institution. Names, masks and balance gaps follow how each
// provider presents them (SimpleFIN puts digits in the name, Plaid sends a mask
// and an "official name", balances are hours or a day apart).
// ---------------------------------------------------------------------------

const MANUAL: u8 = 0;
const SIMPLEFIN: u8 = 1;
const PLAID: u8 = 2;
const PLAID_2: u8 = 3; // a second Plaid login

#[derive(Clone)]
struct Acct {
    label: &'static str,
    c: Candidate,
}

/// An account as one source sends it. `kind` is the type we'd give it.
fn acct(label: &'static str, src: u8, institution: &str, name: &str, kind: &str) -> Acct {
    Acct {
        label,
        c: Candidate {
            connection_id: (src != MANUAL).then(|| Uuid::from_u128(src as u128)),
            is_manual: src == MANUAL,
            institution: institution.into(),
            source_name: name.into(),
            account_type: kind.into(),
            ..Default::default()
        },
    }
}

impl Acct {
    fn mask(mut self, m: &str) -> Self {
        self.c.mask = Some(m.into());
        self
    }
    fn bal(mut self, dollars: f64) -> Self {
        self.c.balance = Some((dollars * 100.0).round() as i64);
        self
    }
    /// Its latest positions (symbol, shares).
    fn pos(mut self, p: &[(&str, f64)]) -> Self {
        self.c.positions = p.iter().map(|(s, q)| (s.to_string(), *q)).collect();
        self.c.holdings = p.len() as i64;
        self
    }
    /// Recent transactions ("2026-12-01", dollars).
    fn txns(mut self, t: &[(&str, f64)]) -> Self {
        self.c.recent = t.iter().map(|(d, a)| (NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap(), (a * 100.0).round() as i64)).collect();
        self.c.txns = t.len() as i64;
        self
    }
    /// How many holding rows it has stored (what decides which copy is kept).
    fn rich(mut self, holdings: i64) -> Self {
        self.c.holdings = holdings;
        self
    }
}

/// Runs the matcher and returns (duplicate, kept) labels, sorted. Accounts listed
/// earlier are older, so with equal data the earlier one is kept.
fn run(accts: &[Acct]) -> Vec<(&'static str, &'static str)> {
    let cs: Vec<Candidate> = accts
        .iter()
        .enumerate()
        .map(|(i, a)| Candidate { id: Uuid::from_u128(1000 + i as u128), created_at: DateTime::<Utc>::from_timestamp(1_700_000_000 + i as i64, 0).unwrap(), ..a.c.clone() })
        .collect();
    let label = |id: Uuid| accts[(id.as_u128() - 1000) as usize].label;
    let mut out: Vec<_> = find(&cs).into_iter().map(|(d, k)| (label(d), label(k))).collect();
    out.sort();
    out
}

#[track_caller]
fn expect(accts: Vec<Acct>, want: &[(&'static str, &'static str)]) {
    let mut want = want.to_vec();
    want.sort();
    assert_eq!(run(&accts), want, "pairs are (duplicate, kept)");
}

// ----- Banks and cards -----

#[test]
fn chase_checking_savings_and_cards() {
    expect(
        vec![
            acct("sf-checking", SIMPLEFIN, "Chase Bank", "TOTAL CHECKING (1234)", "checking").bal(2345.67).txns(&[("2026-12-01", -42.10), ("2026-12-03", 1800.0)]),
            acct("sf-savings", SIMPLEFIN, "Chase Bank", "CHASE SAVINGS (4321)", "savings").bal(10_000.0),
            acct("sf-freedom", SIMPLEFIN, "Chase Bank", "Chase Freedom Unlimited (5678)", "credit_card").bal(-432.10),
            acct("sf-sapphire", SIMPLEFIN, "Chase Bank", "Chase Sapphire Preferred (6113)", "credit_card").bal(-1200.0),
            acct("p-checking", PLAID, "JPMorgan Chase Bank, N.A.", "Chase Total Checking", "checking").mask("1234").bal(2345.67),
            acct("p-savings", PLAID, "Chase", "Chase Savings", "savings").mask("4321").bal(10_000.0),
            acct("p-freedom", PLAID, "Chase", "CREDIT CARD", "credit_card").mask("5678").bal(-450.0),
            acct("p-sapphire", PLAID, "Chase", "Chase Sapphire Preferred", "credit_card").mask("6113").bal(-1260.0),
        ],
        &[("p-checking", "sf-checking"), ("p-savings", "sf-savings"), ("p-freedom", "sf-freedom"), ("p-sapphire", "sf-sapphire")],
    );
}

#[test]
fn bank_of_america_and_its_hsa_under_a_longer_name() {
    expect(
        vec![
            acct("sf-checking", SIMPLEFIN, "Bank of America", "Adv Plus Banking (1111)", "checking").bal(3100.0),
            acct("sf-card", SIMPLEFIN, "Bank of America", "Customized Cash Rewards Visa Signature (2222)", "credit_card").bal(-75.0),
            acct("sf-hsa-cash", SIMPLEFIN, "Health Savings Account by Bank of America", "Cash Account", "hsa").bal(750.0),
            acct("sf-hsa-invest", SIMPLEFIN, "Health Savings Account by Bank of America", "Investment Account", "hsa").bal(0.0),
            acct("sf-fsa", SIMPLEFIN, "Health Savings Account by Bank of America", "Limited Purpose FSA", "hsa").bal(0.0),
            acct("p-checking", PLAID, "Bank of America", "Adv Plus Banking", "checking").mask("1111").bal(3100.0),
            acct("p-card", PLAID, "BofA", "Customized Cash Rewards Visa Signature", "credit_card").mask("2222").bal(-75.0),
            acct("p-hsa", PLAID, "Bank of America", "Health Savings Account", "hsa").bal(750.0),
        ],
        &[("p-checking", "sf-checking"), ("p-card", "sf-card"), ("p-hsa", "sf-hsa-cash")],
    );
}

#[test]
fn wells_fargo_names_with_dots_and_dashes() {
    expect(
        vec![
            acct("sf-checking", SIMPLEFIN, "Wells Fargo", "Everyday Checking ...1234", "checking").bal(820.0),
            acct("sf-card", SIMPLEFIN, "Wells Fargo", "Active Cash Visa Card - 9876", "credit_card").bal(-310.55),
            acct("p-checking", PLAID, "Wells Fargo Bank, N.A.", "WELLS FARGO EVERYDAY CHECKING", "checking").mask("1234").bal(815.0),
            acct("p-card", PLAID, "Wells Fargo", "Active Cash Card", "credit_card").mask("9876").bal(-310.55),
        ],
        &[("p-checking", "sf-checking"), ("p-card", "sf-card")],
    );
}

#[test]
fn amex_five_digit_card_numbers() {
    expect(
        vec![
            acct("sf-blue", SIMPLEFIN, "American Express", "Blue Cash Everyday® (-31005)", "credit_card").bal(-120.0),
            acct("sf-plat", SIMPLEFIN, "American Express", "Platinum Card® (-41007)", "credit_card").bal(-2500.0),
            acct("sf-gold", SIMPLEFIN, "American Express", "Gold Card ending in 51009", "credit_card").bal(-40.0),
            acct("p-blue", PLAID, "Amex", "Blue Cash Everyday®", "credit_card").mask("31005").bal(-120.0),
            acct("p-plat", PLAID, "American Express", "Platinum Card®", "credit_card").mask("41007").bal(-2650.0),
            acct("p-gold", PLAID, "American Express", "American Express Gold Card", "credit_card").mask("51009").bal(-40.0),
        ],
        &[("p-blue", "sf-blue"), ("p-plat", "sf-plat"), ("p-gold", "sf-gold")],
    );
}

#[test]
fn capital_one_is_not_credit_one() {
    expect(
        vec![
            acct("sf-venture", SIMPLEFIN, "Capital One", "Venture X (6111)", "credit_card").bal(-28.0),
            acct("sf-360", SIMPLEFIN, "Capital One 360", "360 Performance Savings (7777)", "savings").bal(5000.0),
            acct("p-other-bank", PLAID, "Credit One Bank", "Platinum Visa", "credit_card").mask("6111").bal(-28.0),
            acct("p-venture", PLAID_2, "Capital One", "Venture X Card", "credit_card").mask("6111").bal(-28.0),
            acct("p-360", PLAID_2, "Capital One", "360 Performance Savings", "savings").mask("7777").bal(5000.0),
        ],
        &[("p-venture", "sf-venture"), ("p-360", "sf-360")],
    );
}

#[test]
fn citi_citibank_and_citizens() {
    expect(
        vec![
            acct("sf-double", SIMPLEFIN, "Citibank", "Citi Double Cash® Card (1234)", "credit_card").bal(-88.0),
            acct("sf-citizens", SIMPLEFIN, "Citizens Bank", "One Deposit Checking (1234)", "checking").bal(88.0),
            acct("p-double", PLAID, "Citi", "Citi Double Cash Card", "credit_card").mask("1234").bal(-88.0),
        ],
        &[("p-double", "sf-double")],
    );
}

#[test]
fn us_bank_with_and_without_dots() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "U.S. Bank", "Altitude Go Visa Signature (4444)", "credit_card").bal(-19.0),
            acct("p", PLAID, "US Bank", "Altitude Go", "credit_card").mask("4444").bal(-19.0),
            acct("sf-checking", SIMPLEFIN, "U.S. Bank National Association", "Smartly Checking (5555)", "checking").bal(1500.0),
            acct("p-checking", PLAID, "U.S. Bank", "Smartly Checking", "checking").mask("5555").bal(1500.0),
        ],
        &[("p", "sf"), ("p-checking", "sf-checking")],
    );
}

#[test]
fn ally_without_masks_pairs_by_name_then_balance() {
    expect(
        vec![
            acct("sf-savings", SIMPLEFIN, "Ally Bank", "Online Savings (1111)", "savings").bal(25_000.0),
            acct("sf-spending", SIMPLEFIN, "Ally Bank", "Spending Account (2222)", "checking").bal(1500.0),
            acct("sf-invest", SIMPLEFIN, "Ally Invest", "Self-Directed Trading (3333)", "brokerage").bal(5000.0),
            acct("p-savings", PLAID, "Ally", "Online Savings Account", "savings").bal(25_010.0),
            acct("p-checking", PLAID, "Ally", "Interest Checking", "checking").bal(1500.0),
        ],
        &[("p-savings", "sf-savings"), ("p-checking", "sf-spending")],
    );
}

#[test]
fn credit_unions_with_long_and_short_names() {
    expect(
        vec![
            acct("sf-nfcu", SIMPLEFIN, "Navy Federal Credit Union", "Membership Savings - 0001", "savings").bal(5.0),
            acct("sf-nfcu-chk", SIMPLEFIN, "Navy Federal Credit Union", "Everyday Checking - 1234", "checking").bal(640.0),
            acct("sf-tech", SIMPLEFIN, "First Tech FCU", "Dividend Rewards Checking (8080)", "checking").bal(900.0),
            acct("sf-penfed", SIMPLEFIN, "PenFed Credit Union", "Power Cash Rewards (2020)", "credit_card").bal(-60.0),
            acct("p-nfcu", PLAID, "Navy Federal", "Share Savings", "savings").mask("0001").bal(5.0),
            acct("p-nfcu-chk", PLAID, "Navy Federal", "EveryDay Checking", "checking").mask("1234").bal(640.0),
            acct("p-tech", PLAID, "First Tech Federal Credit Union", "Dividend Rewards Checking", "checking").bal(910.0),
            acct("p-first-other", PLAID, "First National Bank", "Checking", "checking").mask("8080").bal(900.0),
        ],
        &[("p-nfcu", "sf-nfcu"), ("p-nfcu-chk", "sf-nfcu-chk"), ("p-tech", "sf-tech")],
    );
}

#[test]
fn discover_card_and_bank_and_other_big_banks() {
    expect(
        vec![
            acct("sf-card", SIMPLEFIN, "Discover Credit Card", "Sam (6114)", "credit_card").bal(0.0),
            acct("sf-savings", SIMPLEFIN, "Discover Bank", "Online Savings (5555)", "savings").bal(12_000.0),
            acct("sf-pnc", SIMPLEFIN, "PNC", "Virtual Wallet Spend (3030)", "checking").bal(300.0),
            acct("sf-usaa", SIMPLEFIN, "USAA", "Classic Checking (4040)", "checking").bal(1200.0),
            acct("sf-sofi", SIMPLEFIN, "SoFi", "SoFi Savings (5678)", "savings").bal(8000.0),
            acct("p-card", PLAID, "Discover", "Discover it Card", "credit_card").mask("6114").bal(0.0),
            acct("p-savings", PLAID, "Discover", "Online Savings Account", "savings").mask("5555").bal(12_000.0),
            acct("p-pnc", PLAID, "PNC Bank, National Association", "Spend", "checking").mask("3030").bal(300.0),
            acct("p-usaa", PLAID, "USAA Federal Savings Bank", "USAA CLASSIC CHECKING", "checking").mask("4040").bal(1185.0),
            acct("p-sofi", PLAID, "SoFi Bank", "Savings", "savings").mask("5678").bal(8000.0),
        ],
        &[("p-card", "sf-card"), ("p-savings", "sf-savings"), ("p-pnc", "sf-pnc"), ("p-usaa", "sf-usaa"), ("p-sofi", "sf-sofi")],
    );
}

#[test]
fn chime_pairs_by_shared_transactions_when_balances_lag() {
    let t = [("2026-12-01", -12.99), ("2026-12-02", -54.20), ("2026-12-05", 1450.0), ("2026-12-06", -8.75)];
    let later = [("2026-12-02", -12.99), ("2026-12-03", -54.20), ("2026-12-05", 1450.0), ("2026-12-07", -8.75), ("2026-12-08", -300.0)];
    expect(
        vec![
            acct("sf", SIMPLEFIN, "Chime", "Checking", "checking").bal(1374.06).txns(&t),
            acct("p", PLAID, "Chime", "Spending Account", "checking").bal(1074.06).txns(&later),
        ],
        // The one you had first is kept, though Plaid's copy has more transactions.
        &[("p", "sf")],
    );
}

#[test]
fn two_cards_with_the_same_name_pair_by_balance() {
    expect(
        vec![
            acct("sf-1", SIMPLEFIN, "Chase", "Freedom (1111)", "credit_card").bal(-100.0),
            acct("sf-2", SIMPLEFIN, "Chase", "Freedom (2222)", "credit_card").bal(-2000.0),
            acct("p-1", PLAID, "Chase", "Freedom", "credit_card").bal(-100.0),
            acct("p-2", PLAID, "Chase", "Freedom", "credit_card").bal(-2010.0),
        ],
        &[("p-1", "sf-1"), ("p-2", "sf-2")],
    );
}

#[test]
fn joint_and_individual_checking_without_masks() {
    expect(
        vec![
            acct("sf-mine", SIMPLEFIN, "Chase", "Checking (1111)", "checking").bal(500.0),
            acct("sf-joint", SIMPLEFIN, "Chase", "Checking (2222)", "checking").bal(9000.0),
            acct("p-joint", PLAID, "Chase", "Checking", "checking").bal(9000.0),
            acct("p-mine", PLAID, "Chase", "Checking", "checking").bal(500.0),
        ],
        &[("p-mine", "sf-mine"), ("p-joint", "sf-joint")],
    );
}

// ----- Brokerages, retirement, HSAs, crypto -----

#[test]
fn fidelity_with_masks_and_a_roth() {
    expect(
        vec![
            acct("sf-tod", SIMPLEFIN, "Fidelity Investments", "Individual - TOD (6106)", "brokerage").bal(70_100.50).rich(23),
            acct("sf-roth", SIMPLEFIN, "Fidelity Investments", "ROTH IRA (7777)", "retirement").bal(18_000.0).rich(4),
            acct("sf-rsp", SIMPLEFIN, "Fidelity Investments", "ACME MOTORS RSP (6101)", "brokerage").bal(510.20).rich(3),
            acct("p-tod", PLAID, "Fidelity", "Investment", "brokerage").mask("6106").bal(71_900.25),
            acct("p-roth", PLAID, "Fidelity", "Roth IRA", "retirement").mask("7777").bal(18_100.0),
            acct("p-rsp", PLAID, "Fidelity", "Investment", "retirement").mask("6101").bal(517.40),
        ],
        &[("p-tod", "sf-tod"), ("p-roth", "sf-roth"), ("p-rsp", "sf-rsp")],
    );
}

#[test]
fn fidelity_netbenefits_401k_with_plaid_holdings() {
    expect(
        vec![
            acct("sf-401k", SIMPLEFIN, "Fidelity NetBenefits", "ACME 401(K) PLAN", "retirement").bal(45_000.0),
            acct("sf-hsa", SIMPLEFIN, "Fidelity NetBenefits", "Health Savings Account (2468)", "hsa").bal(7000.0),
            acct("p-401k", PLAID, "Fidelity Investments", "401(k)", "retirement").bal(45_800.0).rich(12),
            acct("p-hsa", PLAID, "Fidelity Investments", "HSA", "brokerage").mask("2468").bal(7020.0),
        ],
        // Plaid's 401(k) copy has the holdings, so it's the one kept.
        &[("sf-401k", "p-401k"), ("p-hsa", "sf-hsa")],
    );
}

#[test]
fn schwab_three_digit_names_and_an_hsa_typed_as_brokerage() {
    expect(
        vec![
            acct("sf-indiv", SIMPLEFIN, "Charles Schwab US", "Individual ...615 (615)", "brokerage").bal(0.0),
            acct("sf-checking", SIMPLEFIN, "Charles Schwab US", "Investor Checking ...616 (616)", "checking").bal(85.50),
            acct("sf-hsa", SIMPLEFIN, "Charles Schwab US", "HSA Brokerage ...017 (017)", "hsa").bal(12_100.50),
            acct("p-indiv", PLAID, "Charles Schwab", "Individual Brokerage", "brokerage").mask("8615").bal(0.0),
            acct("p-checking", PLAID, "Schwab", "Schwab Investor Checking", "checking").mask("8616").bal(85.50),
            acct("p-hsa", PLAID, "Charles Schwab", "HSA Brokerage", "brokerage").mask("8017").bal(12_350.0),
        ],
        &[("p-indiv", "sf-indiv"), ("p-checking", "sf-checking"), ("p-hsa", "sf-hsa")],
    );
}

#[test]
fn vanguard_matches_on_positions() {
    let taxable = [("VTI", 100.5), ("VXUS", 50.0), ("BND", 20.25)];
    let ira = [("VFIAX", 10.0), ("VBTLX", 5.0)];
    expect(
        vec![
            acct("sf-taxable", SIMPLEFIN, "Vanguard", "Brokerage Account", "brokerage").bal(40_000.0).pos(&taxable),
            acct("sf-ira", SIMPLEFIN, "Vanguard", "Traditional IRA", "retirement").bal(6_000.0).pos(&ira),
            acct("p-taxable", PLAID, "The Vanguard Group", "Joint Brokerage", "brokerage").bal(41_000.0).pos(&taxable),
            acct("p-ira", PLAID, "Vanguard", "Rollover IRA", "retirement").bal(6_050.0).pos(&ira),
        ],
        &[("p-taxable", "sf-taxable"), ("p-ira", "sf-ira")],
    );
}

#[test]
fn etrade_and_morgan_stanley() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "E*TRADE", "Individual Brokerage (6789)", "brokerage").bal(15_000.0),
            acct("p", PLAID, "E*TRADE from Morgan Stanley", "Brokerage", "brokerage").mask("6789").bal(15_120.0),
        ],
        &[("p", "sf")],
    );
}

#[test]
fn merrill_is_not_bank_of_america() {
    expect(
        vec![
            acct("sf-cma", SIMPLEFIN, "Merrill", "CMA-Edge (1234)", "brokerage").bal(2200.0),
            acct("p-bofa", PLAID, "Bank of America", "Adv Plus Banking", "checking").mask("1234").bal(2200.0),
            acct("p-cma", PLAID_2, "Merrill Lynch", "CMA Edge", "brokerage").mask("1234").bal(2210.0),
        ],
        &[("p-cma", "sf-cma")],
    );
}

#[test]
fn wealthfront_cash_typed_as_brokerage_by_one_provider() {
    expect(
        vec![
            acct("sf-cash", SIMPLEFIN, "Wealthfront", "Individual 3.80% APY (6104)", "brokerage").bal(30_250.75),
            acct("sf-auto", SIMPLEFIN, "Wealthfront", "Automated Investing (8888)", "brokerage").bal(50_000.0).rich(8),
            acct("p-cash", PLAID, "Wealthfront", "Cash Account", "savings").mask("6104").bal(30_250.75),
            acct("p-auto", PLAID, "Wealthfront Brokerage LLC", "Automated Investing", "brokerage").mask("8888").bal(50_400.0),
        ],
        &[("p-cash", "sf-cash"), ("p-auto", "sf-auto")],
    );
}

#[test]
fn betterment_robo_and_cash() {
    expect(
        vec![
            acct("sf-general", SIMPLEFIN, "Betterment", "General Investing", "brokerage").bal(9_100.0),
            acct("sf-cash", SIMPLEFIN, "Betterment", "Cash Reserve", "savings").bal(2_000.0),
            acct("p-general", PLAID, "Betterment", "Betterment General Investing", "brokerage").bal(9_150.0),
            acct("p-cash", PLAID, "Betterment", "Betterment Cash Reserve", "savings").bal(2_000.0),
        ],
        &[("p-general", "sf-general"), ("p-cash", "sf-cash")],
    );
}

#[test]
fn coinbase_wallets_typed_differently() {
    expect(
        vec![
            acct("sf-btc", SIMPLEFIN, "Coinbase", "BTC Wallet", "other").bal(1_000.0),
            acct("sf-eth", SIMPLEFIN, "Coinbase", "ETH Wallet", "other").bal(400.0),
            acct("sf-usdc", SIMPLEFIN, "Coinbase", "USDC Wallet", "other").bal(400.0),
            acct("p-btc", PLAID, "Coinbase", "BTC Wallet", "brokerage").bal(1_030.0),
            acct("p-eth", PLAID, "Coinbase", "ETH Wallet", "brokerage").bal(395.0),
            acct("p-usdc", PLAID, "Coinbase", "USDC Wallet", "brokerage").bal(400.0),
        ],
        &[("p-btc", "sf-btc"), ("p-eth", "sf-eth"), ("p-usdc", "sf-usdc")],
    );
}

#[test]
fn a_manual_hsa_gives_way_when_you_connect_it() {
    expect(
        vec![
            acct("manual", MANUAL, "HealthEquity", "HealthEquity HSA", "hsa").bal(3250.25),
            acct("plaid", PLAID, "HealthEquity, Inc.", "Health Savings Account", "hsa").mask("1234").bal(3300.10),
        ],
        &[("manual", "plaid")],
    );
}

#[test]
fn a_stale_manual_401k_still_matches_by_name() {
    expect(
        vec![
            acct("manual", MANUAL, "Vanguard", "Vanguard 401k", "retirement").bal(10_000.0),
            acct("plaid", PLAID, "Vanguard", "401(k)", "retirement").bal(52_000.0).rich(6),
        ],
        &[("manual", "plaid")],
    );
}

#[test]
fn one_account_from_three_sources_counts_once() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "Robinhood", "Robinhood Roth IRA (6108)", "retirement").bal(65_200.25).rich(3),
            acct("plaid", PLAID, "Robinhood", "Robinhood Roth IRA", "retirement").mask("6108").bal(65_200.25),
            acct("manual", MANUAL, "Robinhood", "Roth", "retirement").bal(66_000.0),
        ],
        &[("plaid", "sf"), ("manual", "sf")],
    );
}

#[test]
fn two_plaid_logins_and_simplefin_for_one_card() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "Chase", "Sapphire Reserve (4242)", "credit_card").bal(-900.0),
            acct("p1", PLAID, "Chase", "Sapphire Reserve", "credit_card").mask("4242").bal(-900.0),
            acct("p2", PLAID_2, "Chase", "CREDIT CARD", "credit_card").mask("4242").bal(-905.0),
        ],
        &[("p1", "sf"), ("p2", "sf")],
    );
}

// ----- Loans -----

#[test]
fn student_loans_pair_by_balance_among_look_alikes() {
    expect(
        vec![
            acct("sf-101", SIMPLEFIN, "Edfinancial Direct Loan", "about loan 101 Direct Loan  Subsidized 101 Direct Loan  Subsidized", "loan").bal(0.0),
            acct("sf-102", SIMPLEFIN, "Edfinancial Direct Loan", "about loan 102 Direct Loan  Unsubsidized 102 Direct Loan  Unsubsidized", "loan").bal(0.0),
            acct("sf-103", SIMPLEFIN, "Edfinancial Direct Loan", "about loan 103 Direct Loan  Subsidized 103 Direct Loan  Subsidized", "loan").bal(-3000.75),
            acct("sf-104", SIMPLEFIN, "Edfinancial Direct Loan", "about loan 104 Direct Loan  Unsubsidized 104 Direct Loan  Unsubsidized", "loan").bal(-1250.50),
            acct("sf-105", SIMPLEFIN, "Edfinancial Direct Loan", "about loan 105 Direct Loan  Subsidized 105 Direct Loan  Subsidized", "loan").bal(0.0),
            acct("p-sub", PLAID, "Edfinancial Services", "Direct Loan - Subsidized", "loan").bal(-3000.75),
            acct("p-unsub", PLAID, "Edfinancial Services", "Direct Loan - Unsubsidized", "loan").bal(-1250.50),
        ],
        &[("p-sub", "sf-103"), ("p-unsub", "sf-104")],
    );
}

#[test]
fn mortgage_and_car_loan() {
    expect(
        vec![
            acct("sf-home", SIMPLEFIN, "Rocket Mortgage", "Mortgage (1234)", "loan").bal(-350_000.0),
            acct("sf-car", SIMPLEFIN, "Toyota Financial Services", "Auto Loan (9090)", "loan").bal(-18_000.0),
            acct("p-home", PLAID, "Rocket Mortgage", "Home Loan", "loan").mask("1234").bal(-349_200.0),
            acct("p-car", PLAID, "Toyota Financial", "Lease/Loan", "loan").mask("9090").bal(-18_000.0),
        ],
        &[("p-home", "sf-home"), ("p-car", "sf-car")],
    );
}

// ----- Things that must stay apart -----

#[test]
fn look_alikes_that_are_different_accounts_stay_apart() {
    expect(
        vec![
            // Same balance and name at two different banks.
            acct("chase", SIMPLEFIN, "Chase", "Checking", "checking").bal(1000.0),
            acct("schwab", PLAID, "Charles Schwab", "Checking", "checking").bal(1000.0),
            // A card and a checking account with the same last four.
            acct("card", SIMPLEFIN, "Ally", "Card (5555)", "credit_card").bal(-50.0),
            acct("checking", PLAID, "Ally", "Checking", "checking").mask("5555").bal(50.0),
            // Different last four at the same bank, same name and balance.
            acct("amex-1", SIMPLEFIN, "American Express", "Gold Card (-11111)", "credit_card").bal(-10.0),
            acct("amex-2", PLAID, "American Express", "Gold Card", "credit_card").mask("22222").bal(-10.0),
            // Two accounts in the same login are never one account.
            acct("same-1", SIMPLEFIN, "Marcus", "Savings", "savings").bal(500.0),
            acct("same-2", SIMPLEFIN, "Marcus", "Savings", "savings").bal(500.0),
        ],
        &[],
    );
}

#[test]
fn positions_with_nothing_in_common_rule_out_a_match() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "Robinhood", "Robinhood individual (6107)", "brokerage").bal(700.0).pos(&[("HIMS", 50.0), ("FIG", 1.0)]),
            acct("p", PLAID, "Robinhood", "Robinhood individual", "brokerage").bal(700.0).pos(&[("TSLA", 1.0), ("AAPL", 2.0)]),
        ],
        &[],
    );
}

#[test]
fn ambiguous_matches_are_left_for_you() {
    expect(
        vec![
            // Two savings accounts with about the same balance and one generic copy.
            acct("sf-a", SIMPLEFIN, "Marcus by Goldman Sachs", "Online Savings (1111)", "savings").bal(5000.0),
            acct("sf-b", SIMPLEFIN, "Marcus by Goldman Sachs", "Online Savings (2222)", "savings").bal(5001.0),
            acct("p", PLAID, "Marcus", "Online Savings", "savings").bal(5000.50),
            // Zero balances and nothing else to go on.
            acct("sf-zero", SIMPLEFIN, "Robinhood", "Spending (6105)", "checking").bal(0.0),
            acct("p-zero", PLAID, "Robinhood", "Cash Card", "checking").bal(0.0),
            // Too far apart to be the same.
            acct("sf-far", SIMPLEFIN, "TAB Bank", "TAB Save *6112", "savings").bal(9_500.25),
            acct("p-far", PLAID, "TAB Bank", "High Yield Savings", "savings").bal(4_000.0),
        ],
        &[],
    );
}

#[test]
fn accounts_with_no_balance_and_a_generic_name_stay_apart() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "Fidelity Investments", "Individual - TOD (6106)", "brokerage"),
            acct("p", PLAID, "Fidelity", "Investment", "brokerage"),
        ],
        &[],
    );
}

#[test]
fn a_kept_account_never_takes_two_copies_from_one_source() {
    expect(
        vec![
            acct("sf", SIMPLEFIN, "Ally", "Savings", "savings").bal(5000.0),
            acct("p-named", PLAID, "Ally", "Savings", "savings"),
            acct("p-close", PLAID, "Ally", "Money Market", "savings").bal(5000.10),
        ],
        &[("p-named", "sf")],
    );
}

#[test]
fn institution_name_variants() {
    let same = [
        ("Fidelity", "Fidelity Investments"),
        ("Fidelity NetBenefits", "Fidelity"),
        ("Amex", "American Express"),
        ("American Express Credit Card", "Amex"),
        ("Schwab", "Charles Schwab US"),
        ("Chase", "JPMorgan Chase Bank, N.A."),
        ("Bank of America", "Health Savings Account by Bank of America"),
        ("BofA", "Bank of America"),
        ("U.S. Bank", "US Bank"),
        ("US Bank", "U.S. Bank National Association"),
        ("Citi", "Citibank Online"),
        ("Navy Federal", "Navy Federal Credit Union"),
        ("First Tech FCU", "First Tech Federal Credit Union"),
        ("Edfinancial Direct Loan", "Edfinancial Services"),
        ("E*TRADE", "E*TRADE from Morgan Stanley"),
        ("Robinhood", "Robinhood Markets"),
        ("Marcus", "Marcus by Goldman Sachs"),
        ("Goldman Sachs Bank USA", "Marcus by Goldman Sachs"),
        ("HealthEquity", "Health Equity"),
        ("HealthEquity", "HealthEquity, Inc."),
        ("Vanguard", "The Vanguard Group"),
        ("PNC", "PNC Bank, National Association"),
        ("USAA", "USAA Federal Savings Bank"),
        ("Wells Fargo", "Wells Fargo Bank, N.A."),
        ("Discover", "Discover Credit Card"),
        ("Capital One", "Capital One 360"),
        ("Merrill", "Merrill Lynch"),
        ("SoFi", "SoFi Bank"),
        ("Ally Bank", "Ally Invest"),
        ("Toyota Financial Services", "Toyota Financial"),
    ];
    for (a, b) in same {
        assert!(same_institution(a, b), "{a} = {b}");
        assert!(same_institution(b, a), "{b} = {a}");
    }
    let different = [
        ("Chase", "Charles Schwab"),
        ("Capital One", "Credit One Bank"),
        ("Citi", "Citizens Bank"),
        ("Merrill", "Bank of America"),
        ("Ally", "Marcus"),
        ("First Tech FCU", "First National Bank"),
        ("Bank of America", "America First Credit Union"),
        ("Chase", "Purchase Federal Credit Union"),
        ("Navy Federal", "Navy Army Community Credit Union"),
        ("US Bank", "USAA"),
    ];
    for (a, b) in different {
        assert!(!same_institution(a, b), "{a} != {b}");
    }
}

#[test]
fn reads_digits_from_every_naming_style() {
    for (name, mask, want) in [
        ("TOTAL CHECKING (1234)", None, Some("1234")),
        ("Everyday Checking ...1234", None, Some("1234")),
        ("Active Cash Visa Card - 9876", None, Some("9876")),
        ("Blue Cash Everyday® (-31005)", None, Some("1005")),
        ("Gold Card ending in 51009", None, Some("1009")),
        ("TAB Save *6112", None, Some("6112")),
        ("Card ••4242", None, Some("4242")),
        ("Card x4242", None, Some("4242")),
        ("Platinum Card®", Some("41007"), Some("1007")),
        ("Investment", Some("6106"), Some("6106")),
        ("Investment", Some("12"), None),
        ("Individual ...615 (615)", None, None),
        ("Individual 3.80% APY (6104)", None, Some("6104")),
        ("about loan 103 Direct Loan  Subsidized", None, None),
    ] {
        assert_eq!(last4(name, mask).as_deref(), want, "{name} / {mask:?}");
    }
}

// ----- Generated: many institutions, every account sent by both providers -----

/// A tiny deterministic random number generator, so the test is the same every run.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// (SimpleFIN's institution name, Plaid's institution name, account kinds offered).
const INSTITUTIONS: [(&str, &str, &[&str]); 25] = [
    ("Chase Bank", "JPMorgan Chase Bank, N.A.", &["checking", "savings", "credit_card", "credit_card"]),
    ("Bank of America", "BofA", &["checking", "savings", "credit_card"]),
    ("Wells Fargo", "Wells Fargo Bank, N.A.", &["checking", "savings", "credit_card", "loan"]),
    ("Citibank", "Citi", &["checking", "credit_card", "credit_card"]),
    ("American Express", "Amex", &["credit_card", "credit_card", "savings"]),
    ("Capital One", "Capital One 360", &["checking", "savings", "credit_card"]),
    ("Discover Credit Card", "Discover", &["credit_card", "savings"]),
    ("U.S. Bank", "US Bank", &["checking", "credit_card"]),
    ("PNC", "PNC Bank, National Association", &["checking", "savings"]),
    ("Navy Federal Credit Union", "Navy Federal", &["checking", "savings", "credit_card", "loan"]),
    ("USAA", "USAA Federal Savings Bank", &["checking", "savings", "credit_card"]),
    ("Ally Bank", "Ally", &["checking", "savings", "savings"]),
    ("Marcus by Goldman Sachs", "Marcus", &["savings", "savings"]),
    ("SoFi", "SoFi Bank", &["checking", "savings"]),
    ("Fidelity Investments", "Fidelity", &["brokerage", "retirement", "retirement", "hsa"]),
    ("Charles Schwab US", "Charles Schwab", &["brokerage", "checking", "retirement"]),
    ("Vanguard", "The Vanguard Group", &["brokerage", "retirement"]),
    ("E*TRADE", "E*TRADE from Morgan Stanley", &["brokerage", "retirement"]),
    ("Merrill", "Merrill Lynch", &["brokerage", "retirement"]),
    ("Robinhood", "Robinhood Markets", &["brokerage", "retirement", "retirement", "credit_card"]),
    ("Wealthfront", "Wealthfront Brokerage LLC", &["brokerage", "savings"]),
    ("Betterment", "Betterment", &["brokerage", "savings"]),
    ("HealthEquity", "HealthEquity, Inc.", &["hsa"]),
    ("Edfinancial Direct Loan", "Edfinancial Services", &["loan", "loan", "loan"]),
    ("Rocket Mortgage", "Rocket Mortgage", &["loan"]),
];

fn kind_word(kind: &str) -> &'static str {
    match kind {
        "checking" => "Checking",
        "savings" => "Savings",
        "credit_card" => "Credit Card",
        "brokerage" => "Brokerage",
        "retirement" => "IRA",
        "hsa" => "HSA",
        _ => "Loan",
    }
}

/// Builds every institution's accounts as SimpleFIN and Plaid would send them. Returns
/// the accounts and the true pairs (Plaid copy, SimpleFIN copy).
fn generated(seed: u64, plaid_sends_masks: bool) -> (Vec<Acct>, Vec<(String, String)>) {
    let mut r = Lcg(seed);
    let mut accts = vec![];
    let mut truth = vec![];
    let mut used_digits = std::collections::HashSet::new();
    for (inst_i, (sf_inst, p_inst, kinds)) in INSTITUTIONS.iter().enumerate() {
        for (k, kind) in kinds.iter().enumerate() {
            let digits = loop {
                let d = format!("{:04}", r.below(10_000));
                if used_digits.insert(d.clone()) {
                    break d;
                }
            };
            // Balances of one kind at one bank are far apart (each 3x the last), like real accounts.
            let magnitude = (500 + r.below(500)) as f64 * 3f64.powi(k as i32);
            let owed = matches!(*kind, "credit_card" | "loan");
            let bal = if owed { -magnitude } else { magnitude };
            // Plaid's balance is a little different: a few hours later.
            let drift = if matches!(*kind, "brokerage" | "retirement" | "hsa") { 0.03 } else { 0.01 };
            let p_bal = bal * (1.0 + drift * (r.below(200) as f64 / 100.0 - 1.0));
            let word = kind_word(kind);
            let (sf_label, p_label) = (format!("sf-{inst_i}-{k}"), format!("p-{inst_i}-{k}"));
            // Labels live for the whole test run; leaking a few short strings is fine here.
            let (sf_l, p_l): (&'static str, &'static str) = (sf_label.clone().leak(), p_label.clone().leak());
            accts.push(acct(sf_l, SIMPLEFIN, sf_inst, &format!("{word} ({digits})"), kind).bal(bal));
            // Plaid's name is often generic, and sometimes it's the official product name.
            let p_name = if r.below(2) == 0 { word.to_string() } else { format!("{} {word}", p_inst.split(' ').next().unwrap()) };
            let mut p = acct(p_l, PLAID, p_inst, &p_name, kind).bal(p_bal);
            if plaid_sends_masks {
                p = p.mask(&digits);
            }
            accts.push(p);
            truth.push((p_label, sf_label));
        }
    }
    (accts, truth)
}

#[test]
fn generated_accounts_at_25_institutions_all_pair_correctly_with_masks() {
    for seed in 1..=40 {
        let (accts, truth) = generated(seed, true);
        let got: Vec<(String, String)> = run(&accts).into_iter().map(|(d, k)| (d.to_string(), k.to_string())).collect();
        let mut want = truth.clone();
        want.sort();
        assert_eq!(got, want, "seed {seed}");
    }
}

#[test]
fn generated_accounts_without_masks_never_pair_wrongly() {
    let (mut found, mut total) = (0, 0);
    for seed in 1..=40 {
        let (accts, truth) = generated(seed, false);
        let got: Vec<(String, String)> = run(&accts).into_iter().map(|(d, k)| (d.to_string(), k.to_string())).collect();
        for pair in &got {
            assert!(truth.contains(pair), "seed {seed}: wrongly paired {pair:?}");
        }
        found += got.len();
        total += truth.len();
    }
    // With names and balances alone every copy is still found.
    assert_eq!(found, total);
}

#[test]
fn generated_accounts_in_any_order_pair_the_same() {
    let (mut accts, truth) = generated(7, true);
    let mut r = Lcg(99);
    for i in (1..accts.len()).rev() {
        accts.swap(i, r.below(i as u64 + 1) as usize);
    }
    // Order changes which copy is older, so compare pairs either way round.
    let mut got: Vec<(String, String)> =
        run(&accts).into_iter().map(|(d, k)| if d.starts_with("p-") { (d.to_string(), k.to_string()) } else { (k.to_string(), d.to_string()) }).collect();
    got.sort();
    let mut want = truth;
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn generated_partial_overlap_never_pairs_wrongly() {
    // Plaid sends only some of the accounts (you picked a few in Link) and adds others
    // SimpleFIN doesn't have, at the same banks, with balances anywhere.
    let (mut wrong_free, mut found, mut total) = (true, 0, 0);
    for seed in 1..=60 {
        for masks in [true, false] {
            let (accts, _) = generated(seed, masks);
            let mut r = Lcg(seed * 31 + masks as u64);
            let mut kept = vec![];
            let mut real = vec![];
            for pair in accts.chunks(2) {
                kept.push(pair[0].clone());
                if r.below(2) == 0 {
                    kept.push(pair[1].clone());
                    real.push((pair[1].label.to_string(), pair[0].label.to_string()));
                } else if r.below(2) == 0 {
                    // An unrelated account at the same bank, same kind, any balance.
                    let mut other = pair[1].clone();
                    other.label = format!("x-{}", pair[1].label).leak();
                    // Clearly not any real account's balance ($500 to $27,000 here): with a generic
                    // name and no digits, nothing could tell an equal-balance one apart.
                    let dollars = if r.below(2) == 0 { 50 + r.below(150) } else { 60_000 + r.below(40_000) } as i64;
                    other.c.balance = other.c.balance.map(|b| b.signum() * dollars * 100);
                    other.c.mask = masks.then(|| format!("{:04}", 10_000 + r.below(10_000)).chars().skip(1).collect());
                    kept.push(other);
                }
            }
            let got: Vec<(String, String)> = run(&kept).into_iter().map(|(d, k)| (d.to_string(), k.to_string())).collect();
            for pair in &got {
                if !real.contains(pair) {
                    wrong_free = false;
                    eprintln!("seed {seed} masks {masks}: wrongly paired {pair:?}");
                }
            }
            found += got.iter().filter(|p| real.contains(p)).count();
            total += real.len();
        }
    }
    assert!(wrong_free, "some accounts were paired wrongly");
    assert!(found * 100 >= total * 99, "found {found} of {total}");
}

#[test]
fn balances_far_apart_overrule_a_matching_name() {
    expect(
        vec![
            // Same generic name, but $20,000 against $150: two different checking accounts.
            acct("sf", SIMPLEFIN, "Chase", "Checking (1111)", "checking").bal(20_000.0),
            acct("p", PLAID, "Chase", "Checking", "checking").bal(150.0),
            // Crypto moves 11% between updates and still matches by name.
            acct("sf-crypto", SIMPLEFIN, "Robinhood", "Crypto (6110)", "brokerage").bal(1000.40),
            acct("p-crypto", PLAID, "Robinhood", "Robinhood Crypto", "brokerage").bal(1120.90),
            // The same digits win even when one balance is out of date.
            acct("sf-card", SIMPLEFIN, "Discover", "Discover it (6114)", "credit_card").bal(-1500.0),
            acct("p-card", PLAID, "Discover", "Discover it Card", "credit_card").mask("6114").bal(-20.0),
        ],
        &[("p-crypto", "sf-crypto"), ("p-card", "sf-card")],
    );
}

fn txn(day: u32, amount: i64, pending: bool) -> TxnRow {
    TxnRow { id: Uuid::new_v4(), date: NaiveDate::from_ymd_opt(2026, 11, day).unwrap(), amount, pending, payee: String::new() }
}

#[test]
fn the_same_charge_from_both_sources_counts_once_even_a_day_or_two_apart() {
    // Plaid dates a charge the day it was made, SimpleFIN the day it cleared; one is still pending on one side.
    let plaid = [txn(3, -4_250, false), txn(5, -1_999, true), txn(9, 250_000, false)];
    let simplefin = [txn(4, -4_250, false), txn(8, -1_999, false), txn(9, 250_000, false)];
    let m = same_transactions(&plaid, &simplefin);
    assert_eq!(m.len(), 3);
    assert_eq!(m[&plaid[0].id], simplefin[0].id);
    assert_eq!(m[&plaid[1].id], simplefin[1].id, "pending on one side, posted three days later on the other");
}

#[test]
fn transactions_too_far_apart_or_of_another_amount_stay_separate() {
    let a = [txn(1, -500, false), txn(1, -700, false), txn(20, -900, true)];
    let b = [txn(5, -500, false), txn(1, -701, false), txn(26, -900, false)];
    assert!(same_transactions(&a, &b).is_empty(), "4 days apart settled, a cent off, 6 days apart pending");
}

#[test]
fn repeated_amounts_pair_one_to_one_closest_first() {
    // Two $5 coffees on consecutive days on one side, only one of them on the other.
    let a = [txn(10, -500, false), txn(11, -500, false)];
    let b = [txn(11, -500, false)];
    let m = same_transactions(&a, &b);
    assert_eq!(m.len(), 1);
    assert_eq!(m[&a[1].id], b[0].id, "the same-day one is the match; the other is only on one side");
    // Weekly transfers of the same amount each pair with their own week.
    let a: Vec<TxnRow> = (0..4).map(|w| txn(1 + w * 7, -10_000, false)).collect();
    let b: Vec<TxnRow> = (0..4).map(|w| txn(2 + w * 7, -10_000, false)).collect();
    let m = same_transactions(&a, &b);
    assert!((0..4).all(|i| m[&a[i].id] == b[i].id));
}

fn pos(security_id: i64, quantity: f64, value: i64) -> Position {
    Position { security_id, cash: false, quantity, value }
}

#[test]
fn positions_pair_by_security_and_share_count() {
    let kept = [pos(1, 10.0, 100_000), pos(2, 5.0, 50_000), pos(3, 1.234, 9_000)];
    let dup = [pos(1, 10.05, 100_100), pos(2, 50.0, 500_000), pos(3, 1.234, 9_010)];
    assert_eq!(same_positions(&kept, &dup), vec![(1, 1), (3, 3)], "5 shares and 50 shares of fund 2 aren't one position");
}

#[test]
fn a_security_named_differently_by_each_source_pairs_on_its_exact_share_count_and_value() {
    // SimpleFIN gives a bond's CUSIP, Plaid only its name: two security ids for one holding.
    let kept = [pos(1, 10.0, 100_000), pos(7, 25.5, 25_100)];
    let dup = [pos(1, 10.0, 100_000), pos(8, 25.5, 25_000)];
    assert_eq!(same_positions(&kept, &dup), vec![(1, 1), (7, 8)]);
    // Not when the value is far off, or when two positions share the count (which one would it be?).
    assert_eq!(same_positions(&[pos(7, 25.5, 25_100)], &[pos(8, 25.5, 90_000)]), vec![]);
    assert_eq!(same_positions(&[pos(7, 3.0, 300), pos(9, 3.0, 300)], &[pos(8, 3.0, 300)]), vec![]);
    // Cash never borrows a cost.
    let cash = |id| Position { security_id: id, cash: true, quantity: 120.0, value: 12_000 };
    assert_eq!(same_positions(&[cash(4)], &[cash(4)]), vec![]);
    assert_eq!(same_positions(&[cash(4)], &[cash(5)]), vec![]);
}
