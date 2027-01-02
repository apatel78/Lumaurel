//! What a line in an investment account is called: the security and what happened to it, "VTI - Buy",
//! "GOOGL - Dividend". Worked out from the stored text whenever a transaction is shown, so it applies to every
//! one already in the app. Money moving in or out, interest and fees that name no security keep the bank's words.

use std::sync::LazyLock;

use regex::Regex;

use super::names;

fn re(s: &str) -> Regex {
    Regex::new(s).expect("valid")
}

/// First match wins: a reinvestment is also a buy, and a fund called "Dividend Appreciation" is bought and sold too.
static KINDS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r"(?i)\b(REINVESTMENT|REINVEST|DIV REINV)\b", "Reinvestment"),
        (r"(?i)^\s*BUY(?: [0-9]|:)|\bYOU BOUGHT\b|\bPURCHASE INTO\b| - PURCHASED$", "Buy"),
        (r"(?i)^\s*SELL(?: [0-9]|:)|\bYOU SOLD\b|\bREDEMPTION FROM\b| - SOLD$", "Sell"),
        (r"(?i)\bDIVIDEND RECEIVED\b|\b(CASH|QUALIFIED|QUAL|ORDINARY) DIV(IDEND)?\b|^\s*DIVIDEND\b| - DIVIDEND$", "Dividend"),
        (r"(?i)\bFEE CHARGED\b", "Fee"),
        (r"(?i)\bCAP(ITAL)? GAINS?\b", "Capital gain"),
        (r"(?i)^\s*SPLIT:|\bSTOCK SPLIT\b", "Split"),
        (r"(?i)\bDISTRIBUTION\b", "Distribution"),
        (r"(?i) - CONTRIBUTION$|^\s*CONTRIBUTION: ", "Contribution"),
        (r"(?i)\bTRANSFER OF [0-9.,]+ .*SHARES? OF ", "Transfer"),
        (r"(?i)^\s*DEPOSIT OF [0-9.,]+ [A-Z0-9]+ TOTALING ", "Deposit"),
        (r"(?i)^\s*WITHDRAWAL OF [0-9.,]+ [A-Z0-9]+ TOTALING ", "Withdrawal"),
    ]
    .map(|(p, name)| (re(p), name))
    .into()
});
/// "(VOO)", "(BRK.B)".
static TICKER: LazyLock<Regex> = LazyLock::new(|| re(r"\(([A-Z]{1,5}(?:\.[A-Z])?)\)"));
/// Where each source puts the security's name.
static NAMES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)^\s*(?:buy|sell) [0-9.,]+ (?:shares? of )?(.+?) for \$",
        r"(?i)\btransfer of [0-9.,]+ .*?shares? of (.+?)(?: (?:from|to) .*)?$",
        r"(?i)^\s*(?:deposit|withdrawal) of [0-9.,]+ ([a-z0-9]+) totaling ",
        r"(?i)^\s*cash dividend of \$[0-9.,]+ from (.+?)\.?(?: - DIVIDEND)?$",
        r"(?i)^\s*(?:buy|sell|dividend|qualified dividend|split|contribution|deposit|withdrawal|reinvestment): (.+?)(?: - .+)?$",
        r"(?i)\b(?:you bought|you sold|dividend received|reinvestment|(?:purchase into|redemption from) core account) (.+)$",
        r"(?i)^(.+?) - (?:contribution|dividend)$",
    ]
    .map(re)
    .into()
});
/// A line that is only a fund's name.
static ONLY_A_FUND: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^[^:$]*\b(ETF|FUND|INDEX)$"));

/// A payee that is the ticker itself. Not a short company name: "APPLE" beside "shares of Apple".
fn ticker_payee<'a>(payee: &'a str, description: &str) -> Option<&'a str> {
    let short = (1..=5).contains(&payee.len()) && payee.chars().all(|c| c.is_ascii_uppercase()) && !matches!(payee, "CASH" | "FEE" | "ETF" | "FUND");
    let spelled_out = || description.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w != payee && w.eq_ignore_ascii_case(payee));
    (short && !spelled_out()).then_some(payee)
}

/// The security (its ticker when the text has one, else its name) and what happened to it. `repaid`: this bare fund name is one of a dividend and its reinvestment (models::TXN_ROW_SELECT).
pub fn parts(description: &str, payee: &str, kind: &str, amount_cents: i64, repaid: bool) -> Option<(String, &'static str)> {
    let text = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let what = match KINDS.iter().find(|(r, _)| r.is_match(&text)) {
        Some((_, what)) => what,
        // Some sources send nothing but the fund.
        None if kind == "investment" && ONLY_A_FUND.is_match(&text) => match (amount_cents < 0, repaid) {
            (true, true) => "Reinvestment",
            (true, false) => "Buy",
            (false, true) => "Dividend",
            (false, false) => "Sell",
        },
        None => return None,
    };
    let name = if let Some(c) = TICKER.captures(&text) {
        c[1].to_string()
    } else if let Some(t) = ticker_payee(payee, &text) {
        t.to_string()
    } else {
        let found = NAMES.iter().find_map(|r| r.captures(&text)).map_or(if ONLY_A_FUND.is_match(&text) { text.as_str() } else { "" }, |c| c.get(1).expect("matched").as_str());
        let found = found.trim_end_matches("(Cash)").trim();
        // Money, not a security: "Deposit: Electronic Funds Transfer Received (Cash)".
        if found.is_empty() {
            return None;
        }
        // In a sentence a word in capitals is the ticker; otherwise it's a name to tidy.
        if found.len() <= 5 && found.chars().all(|c| c.is_ascii_uppercase()) { found.to_string() } else { names::display(None, found, "mutual_fund") }
    };
    Some((name, what))
}

pub fn title(description: &str, payee: &str, kind: &str, amount_cents: i64, repaid: bool) -> Option<String> {
    parts(description, payee, kind, amount_cents, repaid).map(|(name, what)| format!("{name} - {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_happened() {
        for (d, payee, want) in [
            ("Buy: ALPHABET INC CAP STK CL A - YOU BOUGHT ALPHABET INC CAP STK CL A (GOOGL) (Cash)", "GOOGL", "GOOGL - Buy"),
            ("YOU BOUGHT NVIDIA CORPORATION COM (NVDA) (Cash)", "NVIDIA", "NVDA - Buy"),
            ("Sell: ARM HOLDINGS PLC - YOU SOLD ARM HOLDINGS PLC SPON ADS EACH REP 1... (ARM) (Cash)", "ARM", "ARM - Sell"),
            ("Buy: FIDELITY 500 INDEX FUND - REINVESTMENT FIDELITY 500 INDEX FUND (FXAIX) (Cash)", "FXAIX", "FXAIX - Reinvestment"),
            ("NVIDIA CORPORATION COM - DIVIDEND RECEIVED NVIDIA CORPORATION COM (NVDA) (Cash)", "NVDA", "NVDA - Dividend"),
            ("Cash dividend of $9 from GOOGL - DIVIDEND", "CASH DIVIDEND OF $9 FROM GOOGL - DIVIDEND", "GOOGL - Dividend"),
            ("Dividend: VOO", "VOO", "VOO - Dividend"),
            ("buy 0.500000 shares of VTI for $300.00 each - PURCHASED", "VTI", "VTI - Buy"),
            ("buy 0.02 BTC for $50000.00 each", "BTC", "BTC - Buy"),
            ("buy 0.250000 shares of Vanguard S&P 500 ETF for $600.00 each - PURCHASED", "VOO", "VOO - Buy"),
            ("buy 0.250000 shares of Vanguard S&P 500 ETF for $600.00 each", "VANGUARD S&P 500 ETF", "Vanguard S&P 500 ETF - Buy"),
            ("buy 2 shares of Vanguard Dividend Appreciation ETF for $200.00 each", "", "Vanguard Dividend Appreciation ETF - Buy"),
            ("buy 4.000000 shares of Figma for $50.00 each. This order is partially filled. - PURCHASED", "FIG", "FIG - Buy"),
            ("buy 1 shares of Apple for $200.00 each", "APPLE", "Apple - Buy"),
            ("sell 5.000000 shares of Bullish for $50.00 each - SOLD", "BLSH", "BLSH - Sell"),
            ("REDEMPTION FROM CORE ACCOUNT FIDELITY GOVERNMENT MONEY MARKET (SPAXX) MORNING TRADE (Cash)", "REDEMPTION INTO FIDELITY GOVERNMENT MONEY MARKET", "SPAXX - Sell"),
            ("Withdrawal: ARM HOLDINGS PLC - FEE CHARGED ARM HOLDINGS PLC (ARM) (Cash)", "ARM", "ARM - Fee"),
            ("Deposit: CROWDSTRIKE HLDGS INC CL A - DISTRIBUTION CROWDSTRIKE HLDGS INC CL A (CRWD) (Cash)", "CRWD", "CRWD - Distribution"),
            ("FID GR CO POOL CL S - contribution", "FID.GR.CO.POOL.CL.S", "Fidelity Growth Company Pool Class S - Contribution"),
            ("Completed incoming transfer of 3.000000 long shares of QQQ from Fidelity DTCC 0101 - TRANSFER", "QQQ", "QQQ - Transfer"),
            ("Deposit of 0.025000 ETH totaling $41.25. - DEPOSIT", "ETH DEPOSIT", "ETH - Deposit"),
        ] {
            assert_eq!(title(d, payee, "investment", -100, false).as_deref(), Some(want), "{d}");
        }
    }

    #[test]
    fn a_bare_fund_name_is_told_apart_by_its_money() {
        let t = |cents, repaid| title("VANGUARD S&P 500 ETF", "VANGUARD S&P ETF", "investment", cents, repaid).unwrap();
        assert_eq!([t(-5, false), t(5, false), t(5, true), t(-5, true)].map(|s| s.rsplit(" - ").next().unwrap().to_string()), ["Buy", "Sell", "Dividend", "Reinvestment"]);
    }

    #[test]
    fn money_that_names_no_security_keeps_its_words() {
        for d in [
            "Deposit: Electronic Funds Transfer Received (Cash)", "ACH deposit of $100 into Robinhood Brokerage account ending in 1234 - TRANSFER", "BANK INT 010126-020126 CORNER BANK",
            "Interest on Contribution (IRA Match) - INTEREST", "Stock Lending - INTEREST", "contribution", "11/01/2026 Payroll Deduction", "Completed incoming transfer of $25000.0000 from Fidelity DTCC 0101 - TRANSFER",
            "Miscellaneous fee: Robinhood Gold monthly fee of $5.00. - FEE", "Withdrawal: TRANSFERRED TO VS 123-456789-1 CURRENT CONTRIBUTION (Cash)", "Dividend",
        ] {
            assert_eq!(title(d, "", "investment", 100, false), None, "{d}");
        }
    }
}
