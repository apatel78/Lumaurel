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

/// $1,234.56 in a tabular-number span.
pub fn money(c: impl Num<i64>) -> String {
    format!(r#"<span class="amount">{}</span>"#, esc(&money::format(c.get())))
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

/// "last seen" -> "Last seen": text that follows a dot starts with a capital.
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// How a day reads everywhere: "Today", "Yesterday", the weekday for 2–6 days ago, "Nov 21" earlier
/// this year, and "Jul 20, 2025" from another year. Days ahead are plain dates.
pub fn day_label(d: NaiveDate, today: NaiveDate) -> String {
    use chrono::Datelike;
    match (today - d).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        -1 => "Tomorrow".into(),
        2..=6 | -6..=-2 => d.format("%A").to_string(),
        _ if d.year() == today.year() => d.format("%b %-d").to_string(),
        _ => d.format("%b %-d, %Y").to_string(),
    }
}

/// A day or time after other words: "Last success yesterday, 3:00 AM".
pub fn within(label: String) -> String {
    match label.strip_prefix(['T', 'Y']) {
        Some(rest) if ["oday", "omorrow", "esterday"].iter().any(|d| rest.starts_with(d)) => label.to_lowercase().replace(" am", " AM").replace(" pm", " PM"),
        _ => label,
    }
}

pub fn short_date(d: impl Num<NaiveDate>, today: impl Num<NaiveDate>) -> String {
    day_label(d.get(), today.get())
}

/// A moment, the same way plus the time: "Today, 3:00 AM", "Friday, 3:00 AM", "Jul 20, 2025, 3:00 AM".
pub fn time_label(t: Option<DateTime<Utc>>, tz: Tz) -> String {
    let Some(t) = t else { return "never".into() };
    let local = t.with_timezone(&tz);
    let today = Utc::now().with_timezone(&tz).date_naive();
    format!("{}, {}", day_label(local.date_naive(), today), local.format("%-l:%M %p"))
}

