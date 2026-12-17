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
static CURRENCY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[$€£,\s]|USD"));
static QTY: LazyLock<Regex> = LazyLock::new(|| re(r"\A-?\d*(\.\d+)?\z"));

pub struct Table {
    pub header: Vec<String>,
    pub data: Vec<Vec<String>>,
}

/// A small RFC 4180 parser: quoted fields, "" escapes, separators and line
/// breaks inside quotes, CRLF or LF, a leading byte-order mark. Semicolon-
/// and tab-separated files are detected from the first few lines, so a
/// one-line bank preamble doesn't hide the separator.
pub fn parse(text: &str) -> Vec<Vec<String>> {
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
    let mut rows: Vec<Vec<String>> = vec![];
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
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(ch);
        }
        i += 1;
    }
    if !(field.is_empty() && row.is_empty()) {
        row.push(field);
        rows.push(row);
    }
    rows.into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect()
}

/// The header is the first row with 2+ non-empty cells followed by data, so bank preamble lines are skipped.
pub fn split_header(rows: Vec<Vec<String>>) -> Table {
    let at = (0..rows.len())
        .find(|&i| {
            let filled = rows[i].iter().filter(|c| !c.trim().is_empty()).count();
            let next = rows.get(i + 1).map(|r| r.len()).unwrap_or(0);
            filled >= 2 && next + 1 >= rows[i].len()
        })
        .unwrap_or(0);
    if rows.is_empty() {
        return Table { header: vec![], data: vec![] };
    }
    let header = rows[at].iter().map(|h| h.trim().to_string()).collect();
    let data = rows.into_iter().skip(at + 1).collect();
    Table { header, data }
}

fn ymd(y: i32, m: u32, d: u32) -> Option<NaiveDate> {
    let y = if y < 100 { y + if y >= 70 { 1900 } else { 2000 } } else { y };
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
        return ymd(num(&m, 1), num(&m, 2), num(&m, 3));
    }
    if let Some(m) = NUMERIC.captures(s) {
        return match order {
            "YMD" => None,
            "DMY" => ymd(num(&m, 3), num(&m, 2), num(&m, 1)),
            _ => ymd(num(&m, 3), num(&m, 1), num(&m, 2)),
        };
    }
    if let Some(m) = MON_D_Y.captures(s) {
        return month_index(&m[1]).and_then(|mon| ymd(num(&m, 3), mon, num(&m, 2)));
    }
    if let Some(m) = D_MON_Y.captures(s) {
        return month_index(&m[2]).and_then(|mon| ymd(num(&m, 3), mon, num(&m, 1)));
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
    s = CURRENCY.replace_all(&s, "").to_string();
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

/// Reads a share count ("1,234.5000" -> 1234.5).
pub fn parse_quantity(cell: &str) -> Result<Option<Decimal>, String> {
    let s: String = cell.trim().chars().filter(|c| *c != ',' && !c.is_whitespace()).collect();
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
        assert_eq!(parse_quantity("1,234.5000"), Ok(Some(Decimal::from_str("1234.5000").unwrap())));
    }

    #[test]
    fn parses_quoted_fields_and_skips_preamble() {
        let rows = parse("\u{feff}Account report\nDate;Description;Amount\n2026-11-01;\"Coffee; large\";-4,50\n");
        let t = split_header(rows);
        assert_eq!(t.header, vec!["Date", "Description", "Amount"]);
        assert_eq!(t.data[0][1], "Coffee; large");
    }
}
