//! Holding names people recognize. SimpleFIN and Plaid word the same security differently and each sync brings
//! either one: "1.000 shares of FIG", "Grayscale Bitcoin Mini Trust ETF" for a bitcoin, "Vanguard Index Funds -
//! Vanguard S&P 500 ETF", "LSV LGE CP VALUE EQ". Shown names all pass through here.

use std::sync::LazyLock;

use regex::Regex;

use crate::categorize::casing;

const KNOWN: &[(&str, &str)] = &[
    ("VOO", "Vanguard S&P 500 ETF"), ("VTI", "Vanguard Total Stock Market ETF"), ("VUG", "Vanguard Growth ETF"), ("VTV", "Vanguard Value ETF"),
    ("VXUS", "Vanguard Total International Stock ETF"), ("VT", "Vanguard Total World Stock ETF"), ("VGT", "Vanguard Information Technology ETF"),
    ("VIG", "Vanguard Dividend Appreciation ETF"), ("VYM", "Vanguard High Dividend Yield ETF"), ("BND", "Vanguard Total Bond Market ETF"),
    ("QQQ", "Invesco QQQ Trust"), ("QQQM", "Invesco NASDAQ 100 ETF"), ("SPY", "SPDR S&P 500 ETF"), ("IVV", "iShares Core S&P 500 ETF"),
    ("SCHD", "Schwab US Dividend Equity ETF"), ("FXAIX", "Fidelity 500 Index Fund"), ("SPAXX", "Fidelity Government Money Market Fund"),
    ("GOOGL", "Alphabet Inc Class A"), ("GOOG", "Alphabet Inc Class C"), ("CUR:USD", "US Dollar"),
];
const COINS: &[(&str, &str)] = &[
    ("BTC", "Bitcoin"), ("ETH", "Ethereum"), ("SOL", "Solana"), ("DOGE", "Dogecoin"), ("LTC", "Litecoin"), ("ADA", "Cardano"), ("XRP", "XRP"), ("AVAX", "Avalanche"),
    ("SHIB", "Shiba Inu"), ("USDC", "USD Coin"), ("BCH", "Bitcoin Cash"), ("DOT", "Polkadot"), ("LINK", "Chainlink"), ("MATIC", "Polygon"), ("XLM", "Stellar"), ("UNI", "Uniswap"),
];
/// How workplace plans shorten a fund's name.
const SHORT: &[(&str, &str)] = &[
    ("FID", "Fidelity"), ("SS", "State Street"), ("GR", "Growth"), ("CO", "Company"), ("LGE", "Large"), ("LRG", "Large"), ("LG", "Large"), ("SM", "Small"), ("SML", "Small"),
    ("CP", "Cap"), ("EQ", "Equity"), ("CL", "Class"), ("FD", "Fund"), ("IDX", "Index"), ("INTL", "International"), ("INSTL", "Institutional"), ("TR", "Trust"),
];

static SHARES_OF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*[0-9][0-9.,]*\s+(shares?|units?|coins?)\b").expect("valid"));
static SHARE_CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+-\s+(ordinary|common) (shares|stock).*$").expect("valid"));
static STOCK_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+COM(\s+CL\s+[A-Z])?$").expect("valid"));
static FUND_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+USD(\s+\w{3})?$").expect("valid"));

/// Not a name at all, just how many you own ("1.000 shares of FIG").
pub fn is_junk(name: &str) -> bool {
    name.trim().is_empty() || SHARES_OF.is_match(name)
}

fn find(list: &[(&str, &str)], key: &str) -> Option<String> {
    list.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
}

pub fn display(symbol: Option<&str>, name: &str, security_type: &str) -> String {
    let sym = symbol.unwrap_or("").to_uppercase();
    if let Some(n) = find(KNOWN, &sym) {
        return n;
    }
    if security_type == "crypto" && let Some(n) = find(COINS, sym.strip_suffix("-USD").unwrap_or(&sym)) {
        return n;
    }
    if is_junk(name) {
        return if sym.is_empty() { "Unknown holding".into() } else { sym };
    }
    let plain: String = name.chars().filter(|c| !"®™℠".contains(*c)).collect();
    let text = SHARE_CLASS.replace(plain.trim(), "").into_owned();
    if matches!(security_type, "mutual_fund" | "etf" | "cash" | "bond") {
        // "The trust it belongs to - the fund".
        let fund = text.rsplit(" - ").next().unwrap_or(&text);
        let fund = FUND_TAIL.replace(fund, "");
        let words: Vec<String> = fund.split_whitespace().map(|w| find(SHORT, &w.to_uppercase()).unwrap_or_else(|| w.to_string())).collect();
        return casing::security(&words.join(" "));
    }
    let text = STOCK_TAIL.replace(&text, "");
    casing::security(text.strip_suffix('.').unwrap_or(&text))
}

/// The short code beside the name. Plans send an ID or the name again with dots, which says nothing.
pub fn ticker(symbol: Option<String>) -> Option<String> {
    let s = symbol?;
    if let Some(currency) = s.strip_prefix("CUR:") {
        return Some(currency.to_string());
    }
    let id = s.len() == 9 && s.chars().filter(|c| c.is_ascii_digit()).count() >= 6;
    (!id && !(s.len() > 7 && s.contains('.'))).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sources_wordings_come_out_the_same() {
        for (symbol, names, kind, want) in [
            ("VOO", ["Vanguard 500 Index Fund", "Vanguard Index Funds - Vanguard S&P 500 ETF"], "etf", "Vanguard S&P 500 ETF"),
            ("BTC", ["Grayscale Bitcoin Mini Trust ETF", "Bitcoin"], "crypto", "Bitcoin"),
            ("AMD", ["ADVANCED MICRO DEVICES INC", "Advanced Micro Devices Inc."], "stock", "Advanced Micro Devices Inc"),
            ("CRWD", ["CrowdStrike Holdings Inc", "Crowdstrike Holdings Inc - Ordinary Shares - Class A"], "stock", "CrowdStrike Holdings Inc"),
            ("7530", ["FID GR CO POOL CL S", "Fid Gr Co Pool CL S"], "mutual_fund", "Fidelity Growth Company Pool Class S"),
            ("OOO9", ["LSV LGE CP VALUE EQ", "Lsv Lge Cp Value Eq"], "mutual_fund", "LSV Large Cap Value Equity"),
            ("ON6O", ["SS S&P 500 INDEX I", "Ss S&P 500 Index I"], "mutual_fund", "State Street S&P 500 Index I"),
            ("FIG", ["Figma", "Figma Inc. - Ordinary Shares - Class A"], "stock", ""),
        ] {
            for n in names {
                let got = display(Some(symbol), n, kind);
                assert!(if want.is_empty() { got.starts_with("Figma") } else { got == want }, "{n}: {got}");
            }
        }
        assert_eq!(display(Some("FIG"), "1.000 shares of FIG", "stock"), "FIG");
        assert!(is_junk("0.02397 shares of BTC") && !is_junk("3M Company"));
    }

    #[test]
    fn codes_that_say_nothing_are_left_out() {
        let t = |s: &str| ticker(Some(s.into()));
        assert_eq!((t("CUR:USD").as_deref(), t("BRK.B").as_deref(), t("ON6O").as_deref()), (Some("USD"), Some("BRK.B"), Some("ON6O")));
        assert_eq!((t("857444202"), t("FID.GR.CO.POOL.CL.S")), (None, None));
    }
}
