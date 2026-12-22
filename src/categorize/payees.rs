//! Turns card-statement noise into a stable merchant name, used for rules,
//! merchant memory and display:
//!   "SQ *BLUE BOTTLE COFFEE Oakland CA" -> "BLUE BOTTLE COFFEE"
//!   "AMAZON MKTP US*2K4AB1C23"          -> "AMAZON MKTP US"

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

use super::casing;

const STATES: &str = "AL|AK|AZ|AR|CA|CO|CT|DE|DC|FL|GA|HI|ID|IL|IN|IA|KS|KY|LA|ME|MD|MA|MI|MN|MS|MO|MT|NE|NV|NH|NJ|NM|NY|NC|ND|OH|OK|OR|PA|RI|SC|SD|TN|TX|UT|VT|VA|WA|WV|WI|WY";

fn re(s: &str) -> Regex {
    Regex::new(s).unwrap()
}

static PREFIXES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\ASQ\s*\*\s*", r"\ATST\s*\*\s*", r"\APAYPAL\s*\*\s*", r"\APP\s*\*\s*", r"\ASP\s*\*?\s+", r"\ADD\s*\*\s*",
        r"\APY\s*\*\s*", r"\AIC\s*\*\s*", r"\ACKE\s*\*\s*", r"\AGOOGLE\s*\*\s*", r"\AAPPLE\.COM/BILL\s*",
        r"\APOS\s+(DEBIT|PURCHASE)\s+", r"\A(DEBIT|CHECK)\s?CARD\s+(PURCHASE\s+)?",
        r"\APURCHASE\s+(AUTHORIZED\s+ON\s+\d{1,2}/\d{1,2}\s+)?", r"\ARECURRING\s+(PAYMENT\s+)?",
    ]
    .iter()
    .map(|p| re(p))
    .collect()
});
static STORE_LOCATION: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"\s+\d{{3,}}\s+[A-Z.' ]{{2,30}}\s+({STATES})\z")));
static CITY_STATE: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"\s+[A-Z.']{{2,20}}\s+({STATES})\z")));
static STATE: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"\s+({STATES})\z")));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));
static STAR_CODE: LazyLock<Regex> = LazyLock::new(|| re(r"\*[A-Z0-9]{4,}\b"));
static STORE_NUM: LazyLock<Regex> = LazyLock::new(|| re(r"\s*#\s*\d+"));
static STORE_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"\bSTORE\s+\d+\b"));
static LONG_NUM: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{4,}\b"));
static SHORT_DATE: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{1,2}/\d{1,2}(/\d{2,4})?\b"));
static MASKED: LazyLock<Regex> = LazyLock::new(|| re(r"\bX{2,}\d*\b"));
static STARS: LazyLock<Regex> = LazyLock::new(|| re(r"\*+"));
static TRAILING: LazyLock<Regex> = LazyLock::new(|| re(r"[\s.,\-/]+\z"));
static WORD_START: LazyLock<Regex> = LazyLock::new(|| re(r"(^|[^a-z0-9'.])([a-z])"));
static ACRONYMS: LazyLock<Regex> = LazyLock::new(|| re(r"\b(Usa|Us|Llc|Inc|Atm|Ach|Ira|Hsa|Etf|Btc|Eth|Voo|Vti|Vug|Vxus|Qqq)\b"));

pub fn normalize(raw: &str) -> String {
    let mut s = SPACES.replace_all(&raw.to_uppercase(), " ").trim().to_string();
    loop {
        let mut changed = false;
        for p in PREFIXES.iter() {
            let next = p.replace(&s, "").to_string();
            if next != s {
                s = next.trim().to_string();
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    s = STAR_CODE.replace_all(&s, " ").to_string();
    s = STORE_LOCATION.replace(&s, "").to_string();
    s = CITY_STATE.replace(&s, "").to_string();
    s = STATE.replace(&s, "").to_string();
    s = STORE_NUM.replace_all(&s, " ").to_string();
    s = STORE_WORD.replace_all(&s, " ").to_string();
    s = LONG_NUM.replace_all(&s, " ").to_string();
    s = SHORT_DATE.replace_all(&s, " ").to_string();
    s = MASKED.replace_all(&s, " ").to_string();
    s = STARS.replace_all(&s, " ").to_string();
    s = SPACES.replace_all(&s, " ").trim().to_string();
    s = TRAILING.replace(&s, "").to_string();
    if s.is_empty() { raw.to_uppercase().trim().to_string() } else { s }
}

/// "BLUE BOTTLE COFFEE" -> "Blue Bottle Coffee".
pub fn display(normalized: &str) -> String {
    display_with(normalized, &HashSet::new())
}

/// As `display`, with these ticker symbols kept in capitals.
pub fn display_with(normalized: &str, tickers: &HashSet<String>) -> String {
    // "Purchase" is dropped from card text, but a fund's "purchase into" needs it.
    let whole = if normalized.starts_with("INTO ") { format!("PURCHASE {normalized}") } else { normalized.to_string() };
    // A sentence whose amount was taken out ("ACH DEPOSIT OF $ .00 INTO ... - TRANSFER") is named by what it says first.
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| re(r" OF \$.*\z"));
    static KIND: LazyLock<Regex> = LazyLock::new(|| re(r"\A(.*\b(?:INTEREST|DIVIDEND|TRANSFER|DEPOSIT|FEE)\b.*) - (?:INTEREST|DIVIDEND|TRANSFER|DEPOSIT|FEE)\z"));
    let whole = AMOUNT.replace(&whole, "");
    casing::title(&KIND.replace(&whole, "$1"), tickers)
}

/// A name the app once saved for a merchant with a capital on every word ("Department Of Education"),
/// as it would be named now. One you typed yourself comes back as it is.
pub fn recase(name: String, payee: &str) -> String {
    let lower = payee.to_lowercase();
    let old = WORD_START.replace_all(&lower, |c: &regex::Captures| format!("{}{}", &c[1], c[2].to_uppercase()));
    let old = ACRONYMS.replace_all(&old, |c: &regex::Captures| c[0].to_uppercase());
    if !payee.is_empty() && name == old { display(payee) } else { name }
}

/// Robinhood words a trade as a sentence full of numbers: "Deposit of 0.025000 ETH totaling $41.25." or
/// "buy 0.02 BTC for $50000.00 each". Its name is what was traded: "ETH DEPOSIT", "BTC".
/// (Migration 0024 renames rows stored before this the same way.)
fn trade_name(description: &str) -> Option<String> {
    static COINS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(deposit|withdrawal) of [0-9.,]+ ([a-z0-9]+) totaling \$"));
    static TRADE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(?:buy|sell) [0-9.,]+ (?:shares? of )?(.+?) for \$"));
    if let Some(c) = COINS.captures(description) {
        return Some(format!("{} {}", &c[2], &c[1]).to_uppercase());
    }
    TRADE.captures(description).map(|c| c[1].trim().to_uppercase())
}

/// A source's own payee for such a sentence is the sentence with the numbers taken out ("Buy for Each").
fn is_leftover(payee: &str) -> bool {
    let p = payee.to_uppercase();
    p.contains("TOTALING") || p.contains("FOR EACH")
}

pub fn for_txn(payee: Option<&str>, description: &str) -> String {
    if payee.is_none_or(|p| p.trim().is_empty() || is_leftover(p))
        && let Some(name) = trade_name(description) {
            return name;
        }
    match payee {
        Some(p) if !p.trim().is_empty() => normalize(p),
        _ => normalize(description),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_payees_from_messy_bank_descriptions() {
        assert_eq!(normalize("TST* BLUE BOTTLE COFFEE 0423 SAN FRANCISCO CA"), "BLUE BOTTLE COFFEE");
        assert_eq!(normalize("SQ *JOES PIZZA #12"), "JOES PIZZA");
        assert_eq!(normalize("AMAZON MKTP US*2K4AB1C23"), "AMAZON MKTP US");
        assert_eq!(normalize("STARBUCKS STORE 0421"), "STARBUCKS");
        assert_eq!(display("BLUE BOTTLE COFFEE"), "Blue Bottle Coffee");
        assert_eq!(display("ACME CORP PAYROLL PPD ID"), "Acme Corp Payroll PPD ID");
        assert_eq!(display("AMAZON MKTP US"), "Amazon Mktp US");
    }

    #[test]
    fn names_saved_the_old_way_are_recased_but_yours_are_not() {
        assert_eq!(recase("Department Of Education".into(), "DEPARTMENT OF EDUCATION"), "Department of Education");
        assert_eq!(recase("department of ed".into(), "DEPARTMENT OF EDUCATION"), "department of ed");
        assert_eq!(recase("SimpleFin".into(), ""), "SimpleFin");
        assert_eq!(display("ACH DEPOSIT OF $ .00 INTO ROBINHOOD ROTH IRA ACCOUNT ENDING IN - TRANSFER"), "ACH Deposit");
        assert_eq!(display("INTEREST ON CONTRIBUTION (IRA MATCH) - INTEREST"), "Interest on Contribution (IRA Match)");
        assert_eq!(display("INTO FIDELITY GOVERNMENT MONEY MARKET"), "Purchase into Fidelity Government Money Market");
    }

    #[test]
    fn a_trade_is_named_after_what_was_traded() {
        let n = |payee, d| display(&for_txn(payee, d));
        assert_eq!(n(None, "Deposit of 0.025000 ETH totaling $41.25. - DEPOSIT"), "ETH Deposit");
        assert_eq!(n(Some("Deposit of Totaling"), "Deposit of 0.002000 BTC totaling $90.50."), "BTC Deposit");
        assert_eq!(n(Some("Buy for Each"), "buy 0.02000000 BTC for $50000.00 each"), "BTC");
        assert_eq!(n(Some("Buy Shares of Vti for Each"), "buy 0.350000 shares of VTI for $350.32 each"), "VTI");
        // A real payee stays, and so does an ordinary description.
        assert_eq!(n(Some("Invesco"), "buy 1.150000 shares of Invesco QQQ for $610.43 each"), "Invesco");
        assert_eq!(n(None, "BUY BUY BABY"), "Buy Buy Baby");
    }
}
