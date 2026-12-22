//! Reading bank CSV exports: the file, its header, and date, money and share cells.

use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use std::str::FromStr;

use crate::money;

pub const DATE_ORDERS: [&str; 3] = ["MDY", "DMY", "YMD"];
const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

fn re(s: &str) -> Regex {
    Regex::new(s).unwrap()
}
static TIME: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[T\s]+\d{1,2}:\d{2}(:\d{2})?(\.\d+)?\s*(AM|PM|Z|[+-]\d{2}:?\d{2})?\z"));
static ISO: LazyLock<Regex> = LazyLock::new(|| re(r"\A(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})\z"));
static COMPACT: LazyLock<Regex> = LazyLock::new(|| re(r"\A(\d{4})(\d{2})(\d{2})\z"));
static NUMERIC: LazyLock<Regex> = LazyLock::new(|| re(r"\A(\d{1,2})[-/.](\d{1,2})[-/.](\d{2}|\d{4})\z"));
static MON_D_Y: LazyLock<Regex> = LazyLock::new(|| re(r"\A([A-Za-z]{3})[a-z]*\.?\s+(\d{1,2}),?\s+(\d{4})\z"));
static D_MON_Y: LazyLock<Regex> = LazyLock::new(|| re(r"\A(\d{1,2})[\s-]([A-Za-z]{3})[a-z]*\.?[\s-],?\s*(\d{2}|\d{4})\z"));
static CRDR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\s*\b(CR|DR)\z"));
static CURRENCY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[$€£\s]|USD"));
static QTY: LazyLock<Regex> = LazyLock::new(|| re(r"\A-?\d*(\.\d+)?\z"));

pub struct Table {
    pub header: Vec<String>,
    pub data: Vec<Vec<String>>,
    /// The line of the file each data row starts on.
    pub lines: Vec<usize>,
}

/// A small RFC 4180 parser: quoted fields, "" escapes, separators and line
/// breaks inside quotes, CRLF or LF, a leading byte-order mark. Semicolon-
/// and tab-separated files are detected from the first few lines, so a
/// one-line bank preamble doesn't hide the separator.
pub fn parse(text: &str) -> Vec<Vec<String>> {
    parse_lines(text).into_iter().map(|(_, r)| r).collect()
}

/// As `parse`, with the line each row starts on.
pub fn parse_lines(text: &str) -> Vec<(usize, Vec<String>)> {
    let src = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first_lines: String = src.lines().take(5).collect::<Vec<_>>().join("\n");
    let mut counts = [(',', 0usize), (';', 0), ('\t', 0)];
    let mut in_q = false;
    for ch in first_lines.chars() {
        if ch == '"' {
            in_q = !in_q;
        } else if !in_q {
            for c in counts.iter_mut() {
                if c.0 == ch {
                    c.1 += 1;
                }
            }
        }
    }
    let best = counts.iter().max_by_key(|(c, n)| (*n, if *c == ',' { 1 } else { 0 })).unwrap();
    let sep = if best.1 > 0 { best.0 } else { ',' };

    let chars: Vec<char> = src.chars().collect();
    let mut rows: Vec<(usize, Vec<String>)> = vec![];
    let (mut line, mut started) = (1, 1);
    let mut row: Vec<String> = vec![];
    let mut field = String::new();
    let mut in_quotes = false;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if chars.get(i + 1) == Some(&'"') {
                    field.push('"');
                    i += 1;
                } else {
                    in_quotes = false;
                }
            } else {
                line += (ch == '\n') as usize;
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            in_quotes = true;
        } else if ch == sep {
            row.push(std::mem::take(&mut field));
        } else if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            row.push(std::mem::take(&mut field));
            rows.push((started, std::mem::take(&mut row)));
            line += 1;
            started = line;
        } else {
            field.push(ch);
        }
        i += 1;
    }
    if !(field.is_empty() && row.is_empty()) {
        row.push(field);
        rows.push((started, row));
    }
    rows.into_iter().filter(|(_, r)| r.iter().any(|c| !c.trim().is_empty())).collect()
}

/// The header is the first row with 2+ non-empty cells followed by data, so bank preamble lines
/// are skipped. A row followed by one with a date in it wins, so a summary block above the
/// transactions (Bank of America) isn't taken for the header.
pub fn split_header(rows: Vec<Vec<String>>) -> Table {
    split_numbered(rows.into_iter().enumerate().map(|(i, r)| (i + 1, r)).collect())
}

pub fn split_numbered(numbered: Vec<(usize, Vec<String>)>) -> Table {
    let (lines, rows): (Vec<usize>, Vec<Vec<String>>) = numbered.into_iter().unzip();
    let fits = |i: usize| {
        let filled = rows[i].iter().filter(|c| !c.trim().is_empty()).count();
        let next = rows.get(i + 1).map(|r| r.len()).unwrap_or(0);
        filled >= 2 && next + 1 >= rows[i].len()
    };
    let dated = |i: usize| rows.get(i + 1).is_some_and(|r| r.iter().any(|c| DATE_ORDERS.iter().any(|o| parse_date(c, o).is_some())));
    // A row with a date and an amount of its own is a transaction, not a header.
    let is_data = |r: &Vec<String>| {
        r.iter().any(|c| DATE_ORDERS.iter().any(|o| parse_date(c, o).is_some())) && r.iter().any(|c| c.contains(['.', ',']) && matches!(parse_money(c), Ok(Some(_))))
    };
    let titled = (0..rows.len()).find(|&i| fits(i) && dated(i) && !is_data(&rows[i]));
    if titled.is_none()
        && let Some(first) = rows.iter().position(is_data)
    {
        // No header at all (Wells Fargo): the columns are named after what's in them.
        let data = rows[first..].to_vec();
        return Table { header: names_for(&data), data, lines: lines[first..].to_vec() };
    }
    let at = titled.or_else(|| (0..rows.len()).find(|&i| fits(i))).unwrap_or(0);
    if rows.is_empty() {
        return Table { header: vec![], data: vec![], lines: vec![] };
    }
    let header = rows[at].iter().map(|h| h.trim().to_string()).collect();
    let data = rows.into_iter().skip(at + 1).collect();
    Table { header, data, lines: lines.into_iter().skip(at + 1).collect() }
}

/// Names for the columns of a file that has none: the first dates, the first amounts, and the longest text.
fn names_for(data: &[Vec<String>]) -> Vec<String> {
    let width = data.iter().map(Vec::len).max().unwrap_or(0);
    let cells = |i: usize| data.iter().filter_map(move |r| r.get(i)).map(|c| c.trim()).filter(|c| !c.is_empty());
    let all = |i: usize, test: &dyn Fn(&str) -> bool| cells(i).next().is_some() && cells(i).all(test);
    let is_date = |c: &str| DATE_ORDERS.iter().any(|o| parse_date(c, o).is_some());
    let date = (0..width).find(|&i| all(i, &is_date));
    let amount = (0..width).find(|&i| Some(i) != date && all(i, &|c| c.contains(['.', ',']) && matches!(parse_money(c), Ok(Some(_)))));
    let text = (0..width).filter(|&i| Some(i) != date && Some(i) != amount).max_by_key(|&i| cells(i).map(|c| c.chars().filter(|c| c.is_alphabetic()).count()).sum::<usize>());
    (0..width)
        .map(|i| match Some(i) {
            x if x == date => "Date".to_string(),
            x if x == amount => "Amount".to_string(),
            x if x == text => "Description".to_string(),
            _ => format!("Column {}", i + 1),
        })
        .collect()
}

/// Only two-digit years are short for 19xx or 20xx; "0001" is a mistake, not 2001.
fn ymd(year: &str, m: u32, d: u32) -> Option<NaiveDate> {
    let mut y: i32 = year.parse().ok()?;
    if year.len() <= 2 {
        y += if y >= 70 { 1900 } else { 2000 };
    }
    if y < 1900 {
        return None;
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

fn num<T: FromStr + Default>(c: &regex::Captures, i: usize) -> T {
    c[i].parse().unwrap_or_default()
}

fn month_index(s: &str) -> Option<u32> {
    MONTHS.iter().position(|m| *m == s.to_lowercase()).map(|i| i as u32 + 1)
}

/// Reads 2026-10-05, 20261005, 10/05/2026, 10-05-26, "Oct 5, 2026", "5 Oct 2026",
/// with or without a trailing time. Numeric dates with the year last follow order (US by default).
pub fn parse_date(cell: &str, order: &str) -> Option<NaiveDate> {
    let trimmed = cell.trim();
    let s = TIME.replace(trimmed, "");
    let s = s.as_ref();
    if let Some(m) = ISO.captures(s).or_else(|| COMPACT.captures(s)) {
        return ymd(&m[1], num(&m, 2), num(&m, 3));
    }
    if let Some(m) = NUMERIC.captures(s) {
        return match order {
            "YMD" => None,
            "DMY" => ymd(&m[3], num(&m, 2), num(&m, 1)),
            _ => ymd(&m[3], num(&m, 1), num(&m, 2)),
        };
    }
    if let Some(m) = MON_D_Y.captures(s) {
        return month_index(&m[1]).and_then(|mon| ymd(&m[3], mon, num(&m, 2)));
    }
    if let Some(m) = D_MON_Y.captures(s) {
        return month_index(&m[2]).and_then(|mon| ymd(&m[3], mon, num(&m, 1)));
    }
    None
}

/// Reads "$1,234.56", "-12.3", "(45.00)", "45.00-", "12.00 CR" (credit, +) and "12.00 DR"
/// (debit, -) as cents. Empty cells are None; anything else unreadable is an error.
pub fn parse_money(cell: &str) -> Result<Option<i64>, String> {
    let mut s = cell.trim().to_string();
    if s.is_empty() || s == "-" || s == "--" {
        return Ok(None);
    }
    let mut negative = false;
    if let Some(m) = CRDR.captures(&s.clone()) {
        negative = m[1].eq_ignore_ascii_case("DR");
        s.truncate(m.get(0).unwrap().start());
    }
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        negative = !negative;
        s = s[1..s.len() - 1].to_string();
    }
    if s.ends_with('-') {
        negative = !negative;
        s.pop();
    }
    s = plain_number(&CURRENCY.replace_all(&s, ""));
    if let Some(rest) = s.strip_prefix('+') {
        s = rest.to_string();
    }
    if let Some(rest) = s.strip_prefix('-') {
        negative = !negative;
        s = rest.to_string();
    }
    let cents = money::parse_decimal(&s).map_err(|_| format!("Not an amount: \"{}\"", cell.trim()))?;
    Ok(Some(if negative { -cents } else { cents }))
}

/// "1,234.56", "1.234,56" (European), "12,50" and "1 234,5" to "1234.56"-style text. With both
/// marks the last one is the decimal point; a lone comma with one or two digits after it is a
/// decimal comma; otherwise commas (and repeated dots) group thousands.
pub fn plain_number(cell: &str) -> String {
    let s: String = cell.chars().filter(|c| !c.is_whitespace() && *c != '\'' && *c != '\u{a0}').collect();
    let (comma, dot) = (s.rfind(','), s.rfind('.'));
    let decimal_comma = match (comma, dot) {
        (Some(c), Some(d)) => c > d,
        (Some(c), None) => s.matches(',').count() == 1 && (1..=2).contains(&(s.len() - c - 1)),
        _ => false,
    };
    if decimal_comma {
        s.replace('.', "").replace(',', ".")
    } else if s.matches('.').count() > 1 {
        s.replace([',', '.'], "")
    } else {
        s.replace(',', "")
    }
}

/// Reads a share count ("1,234.5000" -> 1234.5, "1,5" -> 1.5).
pub fn parse_quantity(cell: &str) -> Result<Option<Decimal>, String> {
    let s = plain_number(cell.trim());
    if s.is_empty() || s == "-" {
        return Ok(None);
    }
    if !QTY.is_match(&s) {
        return Err(format!("Not a number: \"{cell}\""));
    }
    let fixed = if let Some(r) = s.strip_prefix("-.") {
        format!("-0.{r}")
    } else if let Some(r) = s.strip_prefix('.') {
        format!("0.{r}")
    } else {
        s.clone()
    };
    Decimal::from_str(&fixed).map(Some).map_err(|_| format!("Not a number: \"{cell}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_four_digit_year_is_never_shortened() {
        assert_eq!(parse_date("01/05/0001", "MDY"), None);
        assert_eq!(parse_date("0001-01-05", "MDY"), None);
        assert_eq!(parse_date("01/05/26", "MDY"), NaiveDate::from_ymd_opt(2026, 1, 5));
    }

    #[test]
    fn reads_csv_dates_and_amounts_in_common_bank_formats() {
        let nov2 = NaiveDate::from_ymd_opt(2026, 11, 2);
        assert_eq!(parse_date("11/02/2026", "MDY"), nov2);
        assert_eq!(parse_date("2026-11-02", "MDY"), nov2);
        assert_eq!(parse_date("20261102", "MDY"), nov2);
        assert_eq!(parse_date("02/11/2026", "DMY"), nov2);
        assert_eq!(parse_date("Nov 2, 2026", "MDY"), nov2);
        assert_eq!(parse_date("2 Nov 2026", "MDY"), nov2);
        assert_eq!(parse_date("11/02/26 10:15 AM", "MDY"), nov2);
        assert_eq!(parse_money("(12.34)"), Ok(Some(-1234)));
        assert_eq!(parse_money("$1,000.00"), Ok(Some(100_000)));
        assert_eq!(parse_money("12.00 DR"), Ok(Some(-1200)));
        assert_eq!(parse_money("45.00-"), Ok(Some(-4500)));
        assert_eq!(parse_money(""), Ok(None));
        assert!(parse_money("abc").is_err());
        // European exports: decimal commas, dots for thousands.
        assert_eq!(parse_money("-12,50"), Ok(Some(-1250)));
        assert_eq!(parse_money("2.500,00"), Ok(Some(250_000)));
        assert_eq!(parse_money("\"1.234,56\"".trim_matches('"')), Ok(Some(123_456)));
        assert_eq!(parse_money("0,99"), Ok(Some(99)));
        assert_eq!(parse_money("1,234"), Ok(Some(123_400)), "a comma before three digits groups thousands");
        assert_eq!(parse_money("1.234.567"), Ok(Some(123_456_700)));
        assert_eq!(parse_quantity("1,5").unwrap(), Some(Decimal::new(15, 1)));
        assert_eq!(parse_quantity("1,234.5000"), Ok(Some(Decimal::from_str("1234.5000").unwrap())));
    }

    #[test]
    fn parses_quoted_fields_and_skips_preamble() {
        let rows = parse("\u{feff}Account report\nDate;Description;Amount\n2026-11-01;\"Coffee; large\";-4,50\n");
        let t = split_header(rows);
        assert_eq!(t.header, vec!["Date", "Description", "Amount"]);
        assert_eq!(t.data[0][1], "Coffee; large");
        assert_eq!(parse_money(&t.data[0][2]), Ok(Some(-450)), "a European amount");
    }

    #[test]
    fn a_file_with_no_header_keeps_its_first_row() {
        let t = split_numbered(parse_lines("\"12/01/2026\",\"-25.10\",\"*\",\"\",\"CORNER SHOP\"\n\n\"12/02/2026\",\"100.00\",\"*\",\"\",\"PAY\"\n"));
        assert_eq!(t.header, ["Date", "Amount", "Column 3", "Column 4", "Description"]);
        assert_eq!((t.data.len(), t.lines), (2, vec![1, 3]));
    }

    #[test]
    fn a_summary_block_above_the_transactions_is_not_the_header() {
        // Bank of America's checking export.
        let rows = parse(
            "Description,,Summary Amt.\nBeginning balance as of 11/01/2026,,\"1,000.00\"\nEnding balance as of 11/30/2026,,\"2,300.00\"\n\n\
             Date,Description,Amount,Running Bal.\n11/02/2026,PAYROLL,\"2,500.00\",\"3,500.00\"\n11/20/2026,Zelle,\"-1,200.00\",\"2,300.00\"\n",
        );
        let t = split_header(rows);
        assert_eq!(t.header, vec!["Date", "Description", "Amount", "Running Bal."]);
        assert_eq!(t.data.len(), 2);
        assert_eq!(crate::imports::mappings::guess_txn(&t.header).balance.as_deref(), Some("Running Bal."));
    }

    #[test]
    fn the_balance_comes_from_the_newest_days_last_row() {
        use crate::imports::{mappings::guess_txn, rows::to_txns};
        let oldest_first = split_header(parse(
            "Date,Description,Amount,Balance\n12/01/2026,Opening,100.00,100.00\n12/10/2026,Coffee,-5.00,95.00\n12/10/2026,Pay,1000.00,1095.00\n",
        ));
        let p = to_txns(&oldest_first.header, &oldest_first.data, &guess_txn(&oldest_first.header)).unwrap();
        assert_eq!(p.latest_balance.map(|b| b.1), Some(109_500));
        let newest_first = split_header(parse(
            "Date,Description,Amount,Balance\n12/10/2026,Pay,1000.00,1095.00\n12/10/2026,Coffee,-5.00,95.00\n12/01/2026,Opening,100.00,100.00\n",
        ));
        let p = to_txns(&newest_first.header, &newest_first.data, &guess_txn(&newest_first.header)).unwrap();
        assert_eq!(p.latest_balance.map(|b| b.1), Some(109_500));
    }
}
