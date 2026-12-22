//! Investment performance over a period [start, finish] (local dates):
//!   change        = V(end) - V(start)
//!   contributions = net money you moved in (+) or out (-) during (start, end]
//!   gain          = change - contributions  (what the market did)
//!   return        = gain / (V(start) + sum of w_i * C_i)   (Modified Dietz)
//! where w_i is the share of the period contribution i was invested.

use chrono::{Datelike, Duration, NaiveDate};

use crate::util::months_back;

pub const PERIODS: [&str; 7] = ["1D", "1W", "1M", "3M", "YTD", "1Y", "ALL"];


pub type Series = Vec<(NaiveDate, i64)>;

/// return_rate is a fraction (0.0123 = 1.23%), None when nothing was invested to measure.
#[derive(Clone, Debug, PartialEq)]
pub struct Perf {
    pub start: NaiveDate,
    pub finish: NaiveDate,
    pub start_value: i64,
    pub end_value: i64,
    pub change: i64,
    pub contributions: i64,
    pub gain: i64,
    pub return_rate: Option<f64>,
}

/// The last value on or before a day (carries forward over gaps). series is oldest first.
pub fn value_on(series: &[(NaiveDate, i64)], day: NaiveDate) -> Option<i64> {
    let mut found = None;
    for (d, c) in series {
        if *d > day {
            break;
        }
        found = Some(*c);
    }
    found
}

pub fn modified_dietz(start: NaiveDate, finish: NaiveDate, start_value: i64, end_value: i64, flows: &[(NaiveDate, i64)]) -> Perf {
    let length = (finish - start).num_days().max(1) as f64;
    let inside: Vec<&(NaiveDate, i64)> = flows.iter().filter(|(d, _)| *d > start && *d <= finish).collect();
    let contributions: i64 = inside.iter().map(|(_, c)| c).sum();
    let change = end_value - start_value;
    let gain = change - contributions;
    let weighted = start_value as f64 + inside.iter().map(|(d, c)| *c as f64 * (finish - *d).num_days() as f64 / length).sum::<f64>();
    Perf {
        start,
        finish,
        start_value,
        end_value,
        change,
        contributions,
        gain,
        return_rate: if weighted > 0.0 { Some(gain as f64 / weighted) } else { None },
    }
}

/// The return of a group some accounts joined partway through. Weighing an opening balance like a deposit made late in
/// the period would divide the gain by next to nothing, so the period is cut at each opening, with that account's money
/// counted from then on, and the pieces are compounded. `openings` are (day, first balance), already in `series`.
pub fn linked_return(start: NaiveDate, finish: NaiveDate, series: &[(NaiveDate, i64)], flows: &[(NaiveDate, i64)], openings: &[(NaiveDate, i64)]) -> Option<f64> {
    let mut cuts: Vec<NaiveDate> = openings.iter().map(|(d, _)| *d).filter(|d| *d > start && *d < finish).chain([start, finish]).collect();
    cuts.sort();
    cuts.dedup();
    let mut growth: Option<f64> = None;
    for w in cuts.windows(2) {
        let opened: i64 = openings.iter().filter(|(d, _)| *d == w[1]).map(|(_, v)| v).sum();
        let end = value_on(series, w[1]).unwrap_or(0) - opened;
        if let Some(r) = modified_dietz(w[0], w[1], value_on(series, w[0]).unwrap_or(0), end, flows).return_rate {
            growth = Some(growth.unwrap_or(1.0) * (1.0 + r));
        }
    }
    growth.map(|g| g - 1.0)
}

/// The start date for a preset period ending at finish. "1D" is the change
/// since the previous snapshot date, since SimpleFIN refreshes once a day.
pub fn period_start(key: &str, finish: NaiveDate, first_date: Option<NaiveDate>, previous: Option<NaiveDate>, custom_from: Option<NaiveDate>) -> NaiveDate {
    let first = first_date.unwrap_or(finish);
    let clamp = |d: NaiveDate| d.max(first);
    match key {
        "1D" => previous.unwrap_or(finish - Duration::days(1)),
        "1W" => clamp(finish - Duration::days(7)),
        "1M" => clamp(months_back(finish, 1)),
        "3M" => clamp(months_back(finish, 3)),
        "YTD" => clamp(NaiveDate::from_ymd_opt(finish.year(), 1, 1).unwrap() - Duration::days(1)),
        "1Y" => clamp(months_back(finish, 12)),
        "ALL" => first,
        _ => clamp(custom_from.unwrap_or(first)),
    }
}

/// Sums several accounts' series into one daily total, carrying each forward.
pub fn combine(list: &[&Series]) -> Series {
    let mut dates: Vec<NaiveDate> = list.iter().flat_map(|s| s.iter().map(|(d, _)| *d)).collect();
    dates.sort();
    dates.dedup();
    let mut idx = vec![0usize; list.len()];
    let mut last = vec![0i64; list.len()];
    dates
        .into_iter()
        .map(|date| {
            let mut sum = 0;
            for (i, s) in list.iter().enumerate() {
                while idx[i] < s.len() && s[idx[i]].0 <= date {
                    last[i] = s[idx[i]].1;
                    idx[i] += 1;
                }
                sum += last[i];
            }
            (date, sum)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn dietz_separates_contributions_from_gain() {
        // $1,000 at start, $500 added halfway, $1,600 at the end: $100 gain.
        let p = modified_dietz(d("2026-01-01"), d("2026-01-31"), 100_000, 160_000, &[(d("2026-01-16"), 50_000)]);
        assert_eq!(p.contributions, 50_000);
        assert_eq!(p.gain, 10_000);
        let r = p.return_rate.unwrap();
        assert!((r - 10_000.0 / 125_000.0).abs() < 1e-9, "{r}");
        assert_eq!(modified_dietz(d("2026-01-01"), d("2026-01-31"), 0, 0, &[]).return_rate, None);
    }

    #[test]
    fn an_account_that_joins_late_does_not_inflate_the_return() {
        // $1,000 all year; $10,000 joins three days before the end and gains $100: 100 / 11,000.
        let series = vec![(d("2025-01-01"), 100_000), (d("2025-12-29"), 1_100_000), (d("2026-01-01"), 1_110_000)];
        let r = linked_return(d("2025-01-01"), d("2026-01-01"), &series, &[], &[(d("2025-12-29"), 1_000_000)]).unwrap();
        assert!((r - 10_000.0 / 1_100_000.0).abs() < 1e-9, "{r}");
        // Nothing joined: the plain figure.
        assert_eq!(linked_return(d("2025-01-01"), d("2025-12-28"), &series, &[], &[]), Some(0.0));
    }

    #[test]
    fn combine_carries_forward_and_period_start_clamps() {
        let a: Series = vec![(d("2026-01-01"), 100), (d("2026-01-03"), 300)];
        let b: Series = vec![(d("2026-01-02"), 10)];
        assert_eq!(combine(&[&a, &b]), vec![(d("2026-01-01"), 100), (d("2026-01-02"), 110), (d("2026-01-03"), 310)]);
        assert_eq!(value_on(&a, d("2026-01-02")), Some(100));
        assert_eq!(value_on(&a, d("2025-12-31")), None);
        assert_eq!(period_start("1M", d("2026-03-31"), Some(d("2026-03-10")), None, None), d("2026-03-10"));
        assert_eq!(period_start("YTD", d("2026-03-31"), Some(d("2020-01-01")), None, None), d("2025-12-31"));
        assert_eq!(period_start("1D", d("2026-03-31"), None, Some(d("2026-03-27")), None), d("2026-03-27"));
    }
}
