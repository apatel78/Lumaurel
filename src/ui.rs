//! HTML helpers the templates share. Each returns escaped, ready-to-insert markup.

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;

use crate::money;
use crate::util::esc;

/// Templates pass values by reference; this lets helpers take either.
pub trait Num<T: Copy> {
    fn get(self) -> T;
}
impl<T: Copy> Num<T> for T {
    fn get(self) -> T {
        self
    }
}
impl<T: Copy> Num<T> for &T {
    fn get(self) -> T {
        *self
    }
}
impl<T: Copy> Num<T> for &&T {
    fn get(self) -> T {
        **self
    }
}

/// $1,234.56 in a tabular-number span. income colors positive amounts green.
pub fn money_span(cents: Option<i64>, income: bool, signed: bool, css: &str) -> String {
    let Some(c) = cents else { return r#"<span class="amount muted">—</span>"#.into() };
    let mut text = money::format(c);
    if signed && c > 0 {
        text = format!("+{text}");
    }
    let mut cls = vec!["amount"];
    if income && c > 0 {
        cls.push("in");
    }
    if !css.is_empty() {
        cls.push(css);
    }
    format!(r#"<span class="{}">{}</span>"#, cls.join(" "), esc(&text))
}

pub fn money(c: impl Num<i64>) -> String {
    money_span(Some(c.get()), false, false, "")
}
/// Plain "$1,234.56" text.
pub fn dollars(c: impl Num<i64>) -> String {
    money::format(c.get())
}

pub fn delimit(n: impl Num<i64>) -> String {
    crate::util::delimit(n.get())
}

/// "3 transactions".
pub fn plural(n: impl Num<i64>, word: &str) -> String {
    crate::util::pluralize(n.get(), word)
}

pub fn month_label(m: NaiveDate) -> String {
    m.format("%B %Y").to_string()
}

pub fn short_date(d: impl Num<NaiveDate>, today: impl Num<NaiveDate>) -> String {
    use chrono::Datelike;
    let (d, today) = (d.get(), today.get());
    if d.year() == today.year() { d.format("%b %-d").to_string() } else { d.format("%b %-d, %Y").to_string() }
}

pub fn time_label(t: Option<DateTime<Utc>>, tz: Tz) -> String {
    let Some(t) = t else { return "never".into() };
    let local = t.with_timezone(&tz);
    let today = Utc::now().with_timezone(&tz).date_naive();
    if local.date_naive() == today { format!("today at {}", local.format("%-l:%M %p")) } else { local.format("%b %-d at %-l:%M %p").to_string() }
}

pub fn dot(color: Option<&str>, size: Option<u32>) -> String {
    let c = color.filter(|c| is_color(c)).unwrap_or("#9ca3af");
    let s = size.map(|s| format!(" width:{s}px;height:{s}px")).unwrap_or_default();
    format!(r#"<span class="dot" style="--c: {c};{s}"></span>"#)
}

/// Only "#rgb"/"#rrggbb" colors reach a style attribute.
pub fn is_color(c: &str) -> bool {
    let b = c.as_bytes();
    (b.len() == 7 || b.len() == 4) && b[0] == b'#' && b[1..].iter().all(|x| x.is_ascii_hexdigit())
}

/// A tiny trend line (no axes) for account rows.
pub fn sparkline(values: &[i64]) -> String {
    if values.len() < 2 {
        return String::new();
    }
    let (min, max) = (*values.iter().min().unwrap(), *values.iter().max().unwrap());
    let span = if max == min { 1.0 } else { (max - min) as f64 };
    let n = (values.len() - 1) as f64;
    let pts: Vec<String> =
        values.iter().enumerate().map(|(i, v)| format!("{:.1},{:.1}", i as f64 * 100.0 / n, 28.0 - (*v - min) as f64 * 26.0 / span)).collect();
    format!(
        r#"<svg viewBox="0 0 100 30" preserveAspectRatio="none" class="spark" aria-hidden="true"><polyline points="{}" fill="none" stroke="var(--chart)" stroke-width="2" vector-effect="non-scaling-stroke"></polyline></svg>"#,
        pts.join(" ")
    )
}
