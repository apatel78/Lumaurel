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

pub fn short_date(d: impl Num<NaiveDate>, today: impl Num<NaiveDate>) -> String {
    use chrono::Datelike;
    let (d, today) = (d.get(), today.get());
    if d.year() == today.year() { d.format("%b %-d").to_string() } else { d.format("%b %-d, %Y").to_string() }
}

pub fn time_label(t: Option<DateTime<Utc>>, tz: Tz) -> String {
    let Some(t) = t else { return "never".into() };
    let local = t.with_timezone(&tz);
    use chrono::Datelike;
    let today = Utc::now().with_timezone(&tz).date_naive();
    let day = local.date_naive();
    let time = local.format("%-l:%M %p");
    if day == today {
        format!("today at {time}")
    } else if today.pred_opt() == Some(day) {
        format!("yesterday at {time}")
    } else if day.year() == today.year() {
        format!("{} at {time}", local.format("%b %-d"))
    } else {
        format!("{} at {time}", local.format("%b %-d, %Y"))
    }
}

