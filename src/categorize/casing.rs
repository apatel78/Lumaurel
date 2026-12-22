//! Puts bank text into readable capitals: "DEPARTMENT OF EDUCATION" -> "Department of Education",
//! "buy 5 shares of VTI for $300 each - PURCHASED" -> "Buy 5 shares of VTI for $300 each".
//! Only for showing: what's stored, searched and matched by rules stays as the bank sent it.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

/// Always capitals.
const UPPER: &[&str] = &[
    "USA", "LLC", "LLP", "PLC", "LP", "ATM", "ACH", "EFT", "EDI", "RTP", "PPD", "ID", "IRA", "HSA", "FSA", "RSP", "ETF", "ADR", "USD", "EUR", "GBP", "APY", "APR", "BTC", "ETH", "VOO",
    "VTI", "VUG", "VXUS", "QQQ", "SPY", "SPAXX", "FXAIX", "SPDR", "S&P", "LSV", "SS", "DTCC", "FMTC", "FBO", "CVS", "MTA", "OMNY", "NYCT", "NYC", "KLM", "SWA", "ITR", "TJ", "BJ", "GM", "GMC",
    "ZF", "UPS", "USPS", "IKEA", "UNIQLO", "BP", "AMC", "REI", "H&M", "AT&T", "IHOP", "KFC", "BMW", "IRS", "DMV", "HBO", "NVIDIA", "CTA", "TSA", "AAA", "PNC", "USAA", "HSBC", "II", "III", "IV", "VI", "VII",
];
/// Names with capitals of their own.
const BRANDS: &[&str] = &[
    "JetBlue", "SimpleFIN", "TickPick", "LineLeap", "HBOMax.com", "YouTube", "PayPal", "GitHub", "DoorDash", "LinkedIn", "OpenAI", "eBay", "iTunes", "iCloud", "StubHub", "AutoZone", "GameStop",
    "PetSmart", "OfficeMax", "ServiceNow", "QuantumScape", "CrowdStrike", "HealthEquity", "McDonald", "McDonalds",
];
/// Small unless they come first.
const SMALL: &[&str] = &["OF", "TO", "FROM", "AND", "THE", "IN", "ON", "INTO", "FOR", "BY", "AT", "OR", "WITH"];
const STATES: &str = " AL AK AZ AR CA CO CT DE DC FL GA HI ID IL IN IA KS KY LA ME MD MA MI MN MS MO MT NE NV NH NJ NM NY NC ND OH OK OR PA RI SC SD TN TX UT VT VA WA WV WI WY ";

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}][\p{L}\p{N}\p{M}'’.&]*").expect("valid"));
static IN_PARENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([A-Z]{1,5})\)").expect("valid"));
static CAPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Z]{1,5}\b").expect("valid"));
/// Robinhood's sentences, where a word in capitals is a ticker.
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:buy|sell) [0-9]| shares? of |^Cash dividend of ").expect("valid"));
/// The kind of trade repeated in capitals at the end.
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)\.? - ([A-Z]+)$").expect("valid"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid"));

/// The fixed spelling of a word that has one.
fn known(word: &str) -> Option<String> {
    let up = word.to_uppercase();
    if UPPER.contains(&up.as_str()) {
        return Some(up);
    }
    BRANDS.iter().find(|b| b.eq_ignore_ascii_case(word)).map(|b| b.to_string())
}

fn capital(word: &str) -> String {
    let mut c = word.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// One word on its own: "BJ'S" -> "BJ's", "O'CALLAGHAN'S" -> "O'Callaghan's", "OF" -> "of" unless first.
fn word(w: &str, first: bool) -> String {
    let core = w.trim_end_matches('.');
    let dots = &w[core.len()..];
    let lower = core.to_lowercase();
    let (base, s) = match lower.strip_suffix("'s") {
        Some(b) => (b, "'s"),
        None => (lower.as_str(), ""),
    };
    let cased = if let Some(k) = known(base) {
        k
    } else if base == "us" {
        "US".into()
    } else if !first && SMALL.contains(&base.to_uppercase().as_str()) {
        base.into()
    } else if let Some(rest) = base.strip_prefix("o'").filter(|r| r.len() > 2) {
        format!("O'{}", capital(rest))
    } else {
        capital(base)
    };
    format!("{cased}{s}{dots}")
}

/// Whether a word here starts a phrase: nothing before it, or a dash, colon or bracket.
fn starts(before: &str) -> bool {
    before.trim_end().chars().last().is_none_or(|c| ":-(*/".contains(c))
}

/// A merchant's stored name (all capitals) as a title. `tickers` stay in capitals.
pub fn title(name: &str, tickers: &HashSet<String>) -> String {
    let s = WORD.replace_all(name, |c: &regex::Captures| {
        let m = c.get(0).expect("whole match");
        if tickers.contains(&m.as_str().to_uppercase()) { m.as_str().to_uppercase() } else { word(m.as_str(), starts(&name[..m.start()])) }
    });
    s.replace("Tab Bank", "TAB Bank")
}

/// The ticker symbols in an investment transaction's text.
pub fn tickers(description: &str) -> HashSet<String> {
    let mut out: HashSet<String> = IN_PARENS.captures_iter(description).map(|c| c[1].to_string()).collect();
    if SENTENCE.is_match(description) {
        let head = TAIL.captures(description).map_or(description, |c| c.get(1).expect("matched").as_str());
        out.extend(CAPS.find_iter(head).map(|m| m.as_str().to_string()));
    }
    out
}

/// The bank's own line, without the shouting. Words it wrote in small letters, codes and tickers are kept.
pub fn describe(raw: &str, investing: bool) -> String {
    let symbols = if investing { tickers(raw) } else { HashSet::new() };
    let mut text = SPACES.replace_all(raw.trim(), " ").into_owned();
    if investing && let Some(c) = TAIL.captures(&text) {
        let said = match &c[2] {
            "PURCHASED" => "buy",
            "SOLD" => "sell",
            other => other,
        };
        if c[1].to_lowercase().contains(&said.to_lowercase()) {
            text = c[1].to_string();
        }
    }
    let s = WORD.replace_all(&text, |c: &regex::Captures| {
        let m = c.get(0).expect("whole match");
        let (w, before, after) = (m.as_str(), &text[..m.start()], &text[m.end()..]);
        let letters = w.chars().filter(|c| c.is_alphabetic()).count();
        let shouted = letters > 1 && !w.chars().any(|c| c.is_lowercase());
        // "TST*", "SQ *": who processed the payment. "9TH" is a word, "AB1C23DE4" isn't.
        let processor = before.is_empty() && letters <= 4 && after.trim_start().starts_with('*');
        let ordinal = ["ST", "ND", "RD", "TH"].iter().any(|e| w.strip_suffix(e).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())));
        let code = processor || !ordinal && w.chars().any(|c| c.is_ascii_digit());
        let state = after.is_empty() && !before.is_empty() && STATES.contains(&format!(" {w} "));
        if code || state || symbols.contains(w) {
            w.to_string()
        } else if shouted {
            word(w, starts(before))
        } else {
            known(w.trim_end_matches('.')).map(|k| k + &w[w.trim_end_matches('.').len()..]).unwrap_or_else(|| w.to_string())
        }
    })
    .replace("Tab Bank", "TAB Bank");
    // A sentence starts with a capital, a web address or a name like eBay doesn't.
    let first = s.split(' ').next().unwrap_or("");
    if first.chars().all(|c| c.is_lowercase()) { capital(&s) } else { s }
}

/// A holding's name.
pub fn security(name: &str) -> String {
    describe(name, false).replace("U S Dollar", "US Dollar")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_read_like_names() {
        for (raw, want) in [
            ("DEPARTMENT OF EDUCATION", "Department of Education"), ("TRANSFER FROM VENMO", "Transfer from Venmo"), ("THE OVEN'S SLICE NEW", "The Oven's Slice New"),
            ("BJ'S WHOLESALE CLUB", "BJ's Wholesale Club"), ("O'CALLAGHAN'S", "O'Callaghan's"), ("CVS", "CVS"), ("TAB BANK ACCOUNT", "TAB Bank Account"), ("JETBLUE", "JetBlue"),
            ("KLM ROYAL DUTCH AIRLINES", "KLM Royal Dutch Airlines"), ("ICHIRAN USA., INC", "Ichiran USA., Inc"), ("VANGUARD S&P ETF", "Vanguard S&P ETF"), ("BY ANTIDOTE", "By Antidote"),
            ("INTEREST ON CONTRIBUTION IRA MATCH", "Interest on Contribution IRA Match"), ("BAR & GRILL", "Bar & Grill"), ("9TH CHICAGO", "9th Chicago"), ("DUNKIN'", "Dunkin'"), ("CAFÉ ÉTOILE", "Café Étoile"), ("REWE KÖLN", "Rewe Köln"),
        ] {
            assert_eq!(title(raw, &HashSet::new()), want);
        }
    }

    #[test]
    fn trades_read_like_sentences() {
        for (raw, want) in [
            ("buy 1.250000 shares of Invesco QQQ for $600.12 each - PURCHASED", "Buy 1.250000 shares of Invesco QQQ for $600.12 each"),
            ("sell 2 shares of Figma for $20 each. This order is partially filled. - SOLD", "Sell 2 shares of Figma for $20 each. This order is partially filled"),
            ("Deposit of 0.025000 ETH totaling $41.25. - DEPOSIT", "Deposit of 0.025000 ETH totaling $41.25"),
            ("Cash dividend of $9 from GOOGL - DIVIDEND", "Cash dividend of $9 from GOOGL"),
            ("Stock Lending - INTEREST", "Stock Lending - Interest"),
            ("YOU BOUGHT NVIDIA CORPORATION COM (NVDA) (Cash)", "You Bought NVIDIA Corporation Com (NVDA) (Cash)"),
            ("Sell: ADVANCED MICRO DEVICES INC - YOU SOLD ADVANCED MICRO DEVICES INC (AMD) (Cash)", "Sell: Advanced Micro Devices Inc - You Sold Advanced Micro Devices Inc (AMD) (Cash)"),
            ("contribution", "Contribution"),
        ] {
            assert_eq!(describe(raw, true), want);
        }
    }

    #[test]
    fn card_text_keeps_its_codes() {
        for (raw, want) in [
            ("AMAZON MKTPL*AB1C23DE4", "Amazon Mktpl*AB1C23DE4"),
            ("TST*SALT & PEPPER", "TST*Salt & Pepper"),
            ("SQ *THE CORNER CAFE", "SQ *The Corner Cafe"),
            ("ANTHROPIC* CLAUDE SUB", "Anthropic* Claude Sub"),
            ("CASH APP*TAYLOR Austin", "Cash App*Taylor Austin"),
            ("W. 18TH CHICAGO", "W. 18th Chicago"),
            ("BJ's Wholesale Club DAYTON OH", "BJ's Wholesale Club Dayton OH"),
            ("Fid Bkg Svc Llc - Moneyline", "Fid Bkg Svc LLC - Moneyline"),
            ("Interest Paid", "Interest Paid"),
        ] {
            assert_eq!(describe(raw, false), want);
        }
        assert_eq!(security("SS S&P 500 INDEX I"), "SS S&P 500 Index I");
        assert_eq!(security("FID GR CO POOL CL S"), "Fid Gr Co Pool Cl S");
    }
}
