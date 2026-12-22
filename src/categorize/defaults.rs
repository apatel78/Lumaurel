//! Built-in keywords: the last resort before Uncategorized.

use regex::Regex;
use std::sync::LazyLock;

fn re(s: &str) -> Regex {
    Regex::new(s).unwrap()
}

/// Student loan servicers (also how the Loans page finds payments when the loan itself isn't linked).
pub const LOAN_SERVICERS: &str = r"\b(EDFINANCIAL|NELNET|MOHELA|AIDVANTAGE|NAVIENT|DEPT EDUCATION|STUDENT LN)\b";

pub static KEYWORDS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (re(r"\b(UBER EATS|DOORDASH|GRUBHUB|POSTMATES|SEAMLESS|CAVIAR)\b"), "dining"),
        (re(r"\b(STARBUCKS|DUNKIN|CHIPOTLE|SWEETGREEN|MCDONALD'?S?|CHICK-?FIL-?A|TACO BELL|WENDY'?S?|BURGER KING|PANERA|DOMINO'?S?|PIZZA|SUBWAY|SHAKE SHACK|CAFE|COFFEE|RESTAURANT|GRILL|BAR & GRILL|KITCHEN|SUSHI|RAMEN|BAKERY|BLUE BOTTLE|PEETS|TST)\b"), "dining"),
        (re(r"\b(TRADER JOE'?S?|WHOLE ?FOODS|WHOLEFDS|SAFEWAY|KROGER|PUBLIX|ALDI|WEGMANS|COSTCO|SAMS CLUB|H-E-B|HEB|GIANT|STOP & SHOP|FOOD LION|SPROUTS|INSTACART|RALPHS|VONS|MARKET BASKET|HARRIS TEETER|GROCERY)\b"), "groceries"),
        (re(r"\b(SHELL|EXXON|EXXONMOBIL|MOBIL|CHEVRON|BP|SUNOCO|CITGO|VALERO|ARCO|MARATHON|SPEEDWAY|WAWA|SHEETZ|QUIKTRIP|RACETRAC|CIRCLE K)\b"), "transportation"),
        // The gas station, not the cents of a price.
        (re(r"(^|\s)(76)(\s|$)"), "transportation"),
        (re(r"\b(UBER|LYFT|MTA|BART|METRO|TRANSIT|PARKING|PARKMOBILE|E-?Z ?PASS|TOLL|AMTRAK|CLIPPER|VENTRA)\b"), "transportation"),
        (re(r"\b(NETFLIX|SPOTIFY|HULU|DISNEY ?PLUS|DISNEYPLUS|HBO ?MAX|MAX\.COM|YOUTUBE ?PREMIUM|APPLE\.COM|ICLOUD|AUDIBLE|PATREON|PARAMOUNT|PEACOCK|DROPBOX|GITHUB|OPENAI|CHATGPT|ANTHROPIC|CLAUDE\.AI|ADOBE|MICROSOFT 365|NYTIMES|SIMPLEFIN)\b"), "subscriptions"),
        // "shopping" is Clothing & Accessories; stores that sell everything go to Other.
        (re(r"\b(MACY'?S?|NORDSTROM|TJ ?MAXX|MARSHALLS|UNIQLO|ZARA|NIKE|ADIDAS|SHEIN|H&M|OLD NAVY|LULULEMON|FOOT LOCKER|SKECHERS|BANANA REPUBLIC|J\.? ?CREW|ABERCROMBIE|AMERICAN EAGLE|URBAN OUTFITTERS|FOREVER 21|ROSS STORES|BURLINGTON|KOHL'?S?|DSW|ZAPPOS)\b"), "shopping"),
        (re(r"\b(AMAZON|AMZN|TARGET|WALMART|BEST BUY|EBAY|ETSY|IKEA|HOME DEPOT|LOWES|APPLE STORE)\b"), "other"),
        (re(r"\b(CVS|WALGREENS|RITE AID|PHARMACY|DENTAL|DENTIST|MEDICAL|HOSPITAL|CLINIC|URGENT CARE|OPTOMETR|LABCORP|QUEST DIAG|DOCTOR)\b"), "health"),
        (re(r"\b(AIRBNB|DELTA|UNITED AIR|AMERICAN AIR|SOUTHWEST|JETBLUE|ALASKA AIR|SPIRIT|FRONTIER AIR|MARRIOTT|HILTON|HYATT|EXPEDIA|BOOKING\.COM|HOTEL|AIRLINE|HERTZ|AVIS|ENTERPRISE RENT)\b"), "travel"),
        (re(r"\b(AMC|REGAL|CINEMA|TICKETMASTER|STUBHUB|STEAM|PLAYSTATION|XBOX|NINTENDO|SPOTIFY LIVE|EVENTBRITE)\b"), "entertainment"),
        (re(r"\b(CON ED|CONED|PG&E|PGE|DUKE ENERGY|NATIONAL GRID|COMCAST|XFINITY|VERIZON|AT&T|T-MOBILE|SPECTRUM|WATER|ELECTRIC|ENERGY|INTERNET|GOOGLE FI|MINT MOBILE)\b"), "housing"),
        (re(r"\b(RENT|MORTGAGE|APARTMENT|PROPERTY MGMT|HOA|ZILLOW RENT|BILT)\b"), "housing"),
        (re(r"\b(SALON|BARBER|SEPHORA|ULTA|SPA|NAIL)\b"), "personal_care"),
        (re(r"\b(TUITION|UDEMY|COURSERA|BOOKSTORE|CHEGG)\b"), "other"),
        (re(r"\b(DONATION|CHARITY|GOFUNDME|RED CROSS)\b"), "gifts"),
        (re(r"\b(LATE FEE|ANNUAL FEE|SERVICE FEE|ATM FEE|FOREIGN TRANSACTION FEE|OVERDRAFT|INTEREST CHARGE|FINANCE CHARGE|MONTHLY FEE)\b"), "other"),
        // Paying a loan moves money to it; it isn't spending.
        (re(LOAN_SERVICERS), "transfer"),
    ]
});

pub static PAYROLL: LazyLock<Regex> = LazyLock::new(|| re(r"\b(PAYROLL|DIR DEP|DIRECT DEP|DIRECT DEPOSIT|SALARY|PAYCHECK|ADP|GUSTO|PAYCHEX)\b"));
pub static INTEREST: LazyLock<Regex> = LazyLock::new(|| re(r"\b(INTEREST (PAYMENT|PAID|EARNED|CREDIT)|INT PAYMENT|BANK INT|INTEREST$)\b"));
/// Money moved to or from a brokerage or exchange is still yours. (Migration 0025 has the same names.)
pub static BROKERS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(ROBINHOOD|COINBASE|WEBULL|KRAKEN|ETRADE|E\*TRADE|BETTERMENT|VANGUARD|FIDELITY INVESTMENTS?|FID BKG SVC|INTERACTIVE BROKERS|SCHWAB BROKERAGE)\b")
});
/// A buy or sell in an investment account: "buy 5 shares of X for $10 each", "Buy: X", "YOU BOUGHT X".
pub static TRADE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(BUY|SELL) [0-9.,]+ .*FOR \$|^\s*(BUY|SELL): |\bYOU (BOUGHT|SOLD)\b"));
/// A fund being bought or sold inside an account.
pub static SECURITY: LazyLock<Regex> = LazyLock::new(|| re(r"\b(ETF|INDEX|FUND|SHARES)\b"));
pub static DIVIDEND: LazyLock<Regex> = LazyLock::new(|| re(r"\b(DIVIDEND|DIV REINV|QUAL DIV|CASH DIV)\b"));
/// Paying a card off, as the card's own statement words it.
pub static CARD_PAYMENT: LazyLock<Regex> = LazyLock::new(|| re(r"\b(PAYMENT|PYMT|AUTOPAY)\b"));
/// Money back into a bank account. (Migration 0030 has the same words, here and below.)
static REFUND: LazyLock<Regex> =
    LazyLock::new(|| re(r"\b(REFUND|REFUNDED|REVERSAL|REVERSED|CHARGEBACK|(PURCHASE|MERCHANDISE|DEBIT CARD|CARD|POS) (RETURN|CREDIT))\b"));
static NOT_REFUND: LazyLock<Regex> = LazyLock::new(|| re(r"\b(TAX|IRS|TREAS|PAYROLL|SALARY)\b"));
/// Moved over from another account of yours. "Transfer from Acme LLC" could be pay, so it has to name an account.
static OWN_TRANSFER: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(TRANSFER FROM ([^,;]* )?(CHECKING|CHK|SAVINGS|SAV|BROKERAGE|MONEY MARKET|ACCT|ACCOUNT|SHARE|[X.*#]*[0-9]+)|(ONLINE|INTERNAL|INTERNET|ACCOUNT|ACCT|FUNDS|MOBILE) (BANKING )?(TRANSFER|XFER)|TRANSFER (IN|CREDIT)|XFER)\b")
});
static FROM_SOMEONE: LazyLock<Regex> =
    LazyLock::new(|| re(r"\b(ZELLE|VENMO|CASH ?APP|PAYPAL|WIRE|PAYROLL|SALARY|DIR(ECT)? DEP(OSIT)?|INVOICE)\b"));

/// What money into a bank account is when it isn't income, from its (upper-case) wording.
pub fn not_income(text: &str) -> Option<&'static str> {
    if REFUND.is_match(text) && !NOT_REFUND.is_match(text) {
        Some("refund")
    } else if OWN_TRANSFER.is_match(text) && !FROM_SOMEONE.is_match(text) {
        Some("transfer")
    } else {
        None
    }
}

/// Paying a card from the bank's side: "DISCOVER E-PAYMENT", "CHASE CREDIT CRD AUTOPAY".
pub static TO_A_CARD: LazyLock<Regex> = LazyLock::new(|| re(r"\b(AUTOPAY|AUTO PAY|E-?PAYMENT|EPAY|CREDIT CA?RD|CARDMEMBER|CARD (PAYMENT|PYMT|PMT)|CRCARDPMT|ONLINE PMT)\b"));
/// Moving money to another account, as banks word it.
pub static MOVED: LazyLock<Regex> = LazyLock::new(|| re(r"\b(TRANSFER|XFER|EDI|ACH PMT|BROKERAGE)\b"));

pub static TRANSFER_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(TRANSFER|XFER|PAYMENT|AUTOPAY|AUTO PAY|ACH|ZELLE|ONLINE PMT|EPAY|E-PAYMENT|MOBILE PMT|THANK YOU|DEPOSIT FROM|WITHDRAWAL TO)\b")
});

pub fn keyword_category(text: &str) -> Option<&'static str> {
    KEYWORDS.iter().find(|(re, _)| re.is_match(text)).map(|(_, k)| *k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands_match_with_or_without_the_s_banks_add() {
        for (text, want) in [
            ("TRADER JOES", "groceries"), ("TRADER JOE S #552", "groceries"), ("MCDONALDS F123", "dining"), ("WENDYS 88", "dining"),
            ("DOMINOS", "dining"), ("MACYS", "shopping"), ("KOHLS", "shopping"),
        ] {
            assert_eq!(keyword_category(text), Some(want), "{text}");
        }
    }
}
