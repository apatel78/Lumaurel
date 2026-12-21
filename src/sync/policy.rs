//! Pure sync scheduling rules (unit tested).

use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

pub const DAILY_REQUEST_BUDGET: i64 = 16;
pub const MANUAL_COOLDOWN_MIN: i64 = 15;
pub const LOCK_STALE_MIN: i64 = 10;
pub const BACKOFF_HOURS: i64 = 24;
/// Re-read this far before the last success, to catch pending items that posted late.
pub const OVERLAP_DAYS: i64 = 10;
/// SimpleFIN serves at most 90 days per request.
pub const MAX_WINDOW_DAYS: i64 = 90;
/// Requests kept free for routine syncs while a backfill runs.
pub const BACKFILL_RESERVE: i64 = 4;
/// A new link loads this much history, however many requests that takes.
pub const BACKFILL_DAYS: i64 = 365;
/// The most you can ask for.
pub const BACKFILL_MAX_YEARS: i64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Cron,
    Manual,
    Backfill,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Cron => "cron",
            Trigger::Manual => "manual",
            Trigger::Backfill => "backfill",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub start: DateTime<Utc>,
    pub finish: DateTime<Utc>,
}

/// History download progress, kept in app_settings per connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backfill {
    pub status: String,
    pub next_end: DateTime<Utc>,
    pub empty_streak: i64,
    pub windows_fetched: i64,
    pub txns_seen: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// How far back to go from `started_at`: a year unless you asked for more.
    #[serde(default = "default_target_days")]
    pub target_days: i64,
}

fn default_target_days() -> i64 {
    BACKFILL_DAYS
}

impl Backfill {
    pub fn running(&self) -> bool {
        self.status == "running"
    }
}

pub fn backfill_key(connection_id: uuid::Uuid) -> String {
    format!("backfill:{connection_id}")
}

/// Why this connection must not be fetched now, or None to go ahead.
pub fn blocked_reason(
    trigger: Trigger,
    now: DateTime<Utc>,
    backoff_until: Option<DateTime<Utc>>,
    tz: Tz,
) -> Option<String> {
    if let Some(b) = backoff_until
        && b > now && trigger != Trigger::Manual {
            return Some(format!(
                "SimpleFIN asked us to slow down; scheduled syncs resume after {}",
                b.with_timezone(&tz).format("%b %-d, %-I:%M %p")
            ));
        }
    None
}

/// How many whole minutes until this connection may be fetched, if it can't be now:
/// the daily budget frees up a day after its oldest counted request, and "Sync now"
/// also waits 15 minutes after the last one. `budget_request_at` is the
/// DAILY_REQUEST_BUDGET-th newest request in the last 24 hours, if there are that many.
pub fn wait_minutes(trigger: Trigger, now: DateTime<Utc>, budget_request_at: Option<DateTime<Utc>>, last_request_at: Option<DateTime<Utc>>) -> Option<i64> {
    let budget = budget_request_at.map(|t| t + Duration::days(1));
    let cooldown = last_request_at.filter(|_| trigger == Trigger::Manual).map(|t| t + Duration::minutes(MANUAL_COOLDOWN_MIN));
    let left = budget.max(cooldown)? - now;
    (left > Duration::zero()).then(|| (left.num_seconds() as f64 / 60.0).ceil() as i64)
}

/// The one sentence (or two) shown when nothing could be fetched. `used` is set when
/// the daily budget is what stopped a connection.
pub fn wait_message(mins: i64, used: Option<i64>) -> String {
    let why = match used {
        Some(used) => format!("Used {used} of {DAILY_REQUEST_BUDGET} requests in the last 24 hours"),
        None => "Already up to date".into(),
    };
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    let time = match (mins / 60, mins % 60) {
        (0, m) => plural(m, "minute"),
        (h, 0) => plural(h, "hour"),
        (h, m) => format!("{} {}", plural(h, "hour"), plural(m, "minute")),
    };
    format!("{why}. Try again in {time}")
}

pub fn routine_window(last_success_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Window {
    let earliest = now - Duration::days(MAX_WINDOW_DAYS);
    let wanted = last_success_at.map(|t| t - Duration::days(OVERLAP_DAYS)).unwrap_or(earliest);
    Window { start: wanted.max(earliest), finish: now + Duration::days(1) }
}

pub fn start_backfill(now: DateTime<Utc>) -> Backfill {
    Backfill {
        status: "running".into(),
        next_end: now + Duration::days(1),
        empty_streak: 0,
        windows_fetched: 0,
        txns_seen: 0,
        started_at: now,
        finished_at: None,
        target_days: BACKFILL_DAYS,
    }
}

/// A finished download that stopped short of a year (older links stopped after two empty windows)
/// picks up where it left off.
pub fn resume_to_a_year(b: &Backfill, now: DateTime<Utc>) -> Option<Backfill> {
    (!b.running() && b.next_end > now - Duration::days(b.target_days)).then(|| Backfill {
        status: "running".into(),
        empty_streak: 0,
        started_at: now,
        finished_at: None,
        ..b.clone()
    })
}

pub fn backfill_window(b: &Backfill) -> Window {
    Window { start: b.next_end - Duration::days(MAX_WINDOW_DAYS), finish: b.next_end }
}

pub fn advance_backfill(b: &Backfill, txn_count: i64, now: DateTime<Utc>) -> Backfill {
    let start = backfill_window(b).start;
    let streak = if txn_count == 0 { b.empty_streak + 1 } else { 0 };
    let done = start <= b.started_at - Duration::days(b.target_days);
    Backfill {
        status: if done { "done".into() } else { "running".into() },
        next_end: start,
        empty_streak: streak,
        windows_fetched: b.windows_fetched + 1,
        txns_seen: b.txns_seen + txn_count,
        started_at: b.started_at,
        finished_at: if done { Some(now) } else { b.finished_at },
        target_days: b.target_days,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn routine_sync_window_never_exceeds_simplefins_90_days() {
        let now = Utc.with_ymd_and_hms(2026, 11, 17, 0, 0, 0).unwrap();
        assert_eq!(routine_window(None, now).start, now - Duration::days(90));
        assert_eq!(routine_window(Some(now - Duration::days(1)), now).start, now - Duration::days(11));
    }

    #[test]
    fn daily_request_budget_blocks_further_syncs() {
        let now = Utc::now();
        let ago = |mins| Some(now - Duration::minutes(mins));
        // The 15-minute wait is for "Sync now" only, and counts down.
        assert_eq!(wait_minutes(Trigger::Manual, now, None, ago(2)), Some(13));
        assert_eq!(wait_minutes(Trigger::Manual, now, None, ago(15)), None);
        assert_eq!(wait_minutes(Trigger::Cron, now, None, ago(2)), None);
        // Out of requests: until the oldest counted one is a day old, however recent the last one.
        assert_eq!(wait_minutes(Trigger::Cron, now, ago(23 * 60), ago(2)), Some(60));
        assert_eq!(wait_minutes(Trigger::Manual, now, ago(20 * 60), ago(2)), Some(240));
        assert_eq!(wait_minutes(Trigger::Manual, now, ago(24 * 60 - 5), ago(2)), Some(13));
        assert_eq!(wait_message(13, None), "Already up to date. Try again in 13 minutes");
        assert_eq!(wait_message(1, Some(16)), "Used 16 of 16 requests in the last 24 hours. Try again in 1 minute");
        assert_eq!(wait_message(125, Some(16)), "Used 16 of 16 requests in the last 24 hours. Try again in 2 hours 5 minutes");
    }

    #[test]
    fn short_histories_resume_until_a_year_is_loaded() {
        let now = Utc::now();
        let mut b = advance_backfill(&start_backfill(now - Duration::days(200)), 3, now - Duration::days(200));
        b.status = "done".into();
        b.next_end = now - Duration::days(100);
        let r = resume_to_a_year(&b, now).expect("only 100 days back");
        assert!(r.running() && r.next_end == b.next_end);
        b.next_end = now - Duration::days(400);
        assert!(resume_to_a_year(&b, now).is_none());
    }

    #[test]
    fn asking_for_more_years_keeps_going_and_old_saved_state_still_reads() {
        let now = Utc::now();
        let mut b = start_backfill(now);
        while b.running() {
            b = advance_backfill(&b, 0, now);
        }
        b.target_days = 365 * 3;
        let mut b = resume_to_a_year(&b, now).expect("a year is loaded, three were asked for");
        let mut windows = 0;
        while b.running() {
            b = advance_backfill(&b, 0, now);
            windows += 1;
        }
        assert!(b.next_end <= now - Duration::days(365 * 3) && windows == 8, "eight more 90-day requests reach three years");
        let old: Backfill = serde_json::from_str(r#"{"status":"done","nextEnd":"2026-01-01T00:00:00Z","emptyStreak":2,"windowsFetched":3,"txnsSeen":4,"startedAt":"2026-12-01T00:00:00Z","finishedAt":null}"#).unwrap();
        assert_eq!(old.target_days, 365);
    }

    #[test]
    fn backfill_loads_a_year_whether_or_not_there_are_transactions() {
        let now = Utc::now();
        let mut b = start_backfill(now);
        let mut windows = 0;
        while b.running() {
            // Empty windows don't end it early.
            b = advance_backfill(&b, 0, now);
            windows += 1;
            assert!(windows < 20);
        }
        assert_eq!(windows, 5, "five 90-day requests cover a year");
        assert!(b.next_end <= now - Duration::days(365));
    }
}
