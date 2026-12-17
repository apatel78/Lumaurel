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

pub fn icon(name: &str) -> String {
    let d = match name {
        "home" => "M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5v-6h-6v6H4a1 1 0 0 1-1-1z",
        "accounts" => "M3 9h18M5 9v9m4.5-9v9m5-9v9M19 9v9M2 20h20M12 3l9 4H3z",
        "transactions" => "M4 6h16M4 12h16M4 18h10",
        "spending" => "M12 3v18M17 7H9.5a3.5 3.5 0 0 0 0 7h5a3.5 3.5 0 0 1 0 7H6",
        "more" => "M5 12h.01M12 12h.01M19 12h.01",
        "income" => "M12 19V5m-6 6 6-6 6 6",
        "investments" => "M3 17l6-6 4 4 8-8M15 7h6v6",
        "hsa" => "M12 21s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 11c0 5.6-7 10-7 10z",
        _ => "M4 7h16v10H4zM8 12h.01M16 12h.01M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
    };
    let sw = if name == "more" { "3" } else { "1.8" };
    format!(
        r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="{sw}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="{d}"></path></svg>"#
    )
}

/// One bottom/side navigation link.
pub fn nav_link(label: &str, href: &str, icon_name: &str, current_path: &str, prefixes: &[&str]) -> String {
    let current = if prefixes.is_empty() { current_path == href } else { prefixes.iter().any(|p| current_path.starts_with(p)) };
    format!(
        r#"<a href="{}"{}>{}<span>{}</span></a>"#,
        esc(href),
        if current { r#" aria-current="page""# } else { "" },
        icon(icon_name),
        esc(label)
    )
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
