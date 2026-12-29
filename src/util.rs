//! Small helpers: dates, months, text.

use chrono::{Datelike, Duration, NaiveDate};

pub fn month_start(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap()
}

/// The first day of the month `n` months after (or before, if negative) `d`'s month.
pub fn add_months(d: NaiveDate, n: i32) -> NaiveDate {
    let total = d.year() * 12 + d.month0() as i32 + n;
    NaiveDate::from_ymd_opt(total.div_euclid(12), total.rem_euclid(12) as u32 + 1, 1).unwrap()
}

/// Same day `n` months earlier, clamped to the month's last day (like Ruby's prev_month).
pub fn months_back(d: NaiveDate, n: i32) -> NaiveDate {
    let first = add_months(d, -n);
    let last = month_end(first).day();
    first.with_day(d.day().min(last)).unwrap()
}

pub fn month_end(d: NaiveDate) -> NaiveDate {
    add_months(d, 1) - Duration::days(1)
}

/// "2026-11" to the first of that month.
pub fn parse_month(s: &str) -> Option<NaiveDate> {
    if s.len() != 7 {
        return None;
    }
    NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d").ok()
}

/// "2026-12-31". Not a year nobody means: a date box takes "12/20/26" for the year 26.
pub fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().filter(|d| (1900..=2200).contains(&d.year()))
}

/// What a form's date box needs when `parse_iso_date` finds no date in it.
pub fn date_problem(raw: &str) -> &'static str {
    if raw.trim().is_empty() { "Pick a date" } else { "Check the date: type the year in full, like 2026" }
}

/// A typed name without spaces around it, or nothing when all of it is invisible (a zero-width space).
pub fn typed_name(raw: &str) -> &str {
    let unseen = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}');
    if raw.chars().all(unseen) { "" } else { raw.trim() }
}

/// The day your history starts, from the days with something on record and how many. A few old ones on their own (one
/// mistyped or imported from years ago) aren't months of history with nothing in them, so those are passed over.
pub fn history_start(days: &[(NaiveDate, i64)]) -> Option<NaiveDate> {
    let total: i64 = days.iter().map(|d| d.1).sum();
    let mut start = 0;
    let mut before = 0;
    for i in 1..days.len() {
        before += days[i - 1].1;
        if before > 3 || (total - before) < 10 {
            break;
        }
        if (days[i].0 - days[i - 1].0).num_days() > 60 {
            start = i;
        }
    }
    days.get(start).map(|d| d.0)
}

pub fn month_key(d: NaiveDate) -> String {
    d.format("%Y-%m").to_string()
}

pub fn pluralize(n: i64, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else if word.ends_with("ch") || word.ends_with('s') {
        format!("{} {word}es", delimit(n))
    } else {
        format!("{} {word}s", delimit(n))
    }
}

/// 12345 -> "12,345".
pub fn delimit(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// Escapes text for HTML (helpers that build markup use this for every value).
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Several messages as one, ". " between them and no period at the end.
pub fn sentences<S: AsRef<str>>(parts: &[S]) -> String {
    parts.iter().map(|p| p.as_ref().trim().trim_end_matches('.')).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(". ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stray_old_transaction_does_not_start_your_history() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let (stray, first, next) = ((d("2019-03-01"), 1), (d("2026-10-05"), 20), (d("2026-11-05"), 20));
        assert_eq!(history_start(&[stray, first, next]), Some(first.0));
        assert_eq!(history_start(&[(d("2019-03-01"), 12), first, next]), Some(d("2019-03-01")), "a real month, then a gap");
        assert_eq!(history_start(&[stray, (d("2026-10-05"), 2)]), Some(stray.0), "hardly anything on record at all");
        assert_eq!(history_start(&[]), None);
    }

    #[test]
    fn unlikely_years_and_invisible_names_are_not_taken() {
        assert_eq!(parse_iso_date("0026-12-20"), None);
        assert!(parse_iso_date("2026-12-20").is_some());
        assert_eq!((typed_name("\u{200b} "), typed_name(" Cash ")), ("", "Cash"));
    }

    #[test]
    fn month_math() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 31).unwrap();
        assert_eq!(months_back(d, 1), NaiveDate::from_ymd_opt(2026, 2, 28).unwrap());
        assert_eq!(add_months(d, -3), NaiveDate::from_ymd_opt(2025, 12, 1).unwrap());
        assert_eq!(month_end(d), d);
        assert_eq!(parse_month("2026-11"), NaiveDate::from_ymd_opt(2026, 11, 1));
        assert_eq!(pluralize(2, "match"), "2 matches");
        assert_eq!(pluralize(1200, "row"), "1,200 rows");
    }
}
