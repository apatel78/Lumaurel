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
pub const BACKFILL_EMPTY_WINDOWS: i64 = 2;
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
    requests_last_24h: i64,
    backoff_until: Option<DateTime<Utc>>,
    tz: Tz,
) -> Option<String> {
    if let Some(b) = backoff_until
        && b > now && trigger != Trigger::Manual {
            return Some(format!(
                "SimpleFIN asked us to slow down; scheduled syncs resume after {}.",
                b.with_timezone(&tz).format("%b %-d, %-I:%M %p")
            ));
        }
    if requests_last_24h >= DAILY_REQUEST_BUDGET {
        return Some(format!("Used {requests_last_24h} of {DAILY_REQUEST_BUDGET} requests in the last 24 hours. Try again later."));
    }
    None
}

/// "Sync now" waits 15 minutes between fetches: the whole minutes still to go, if any.
pub fn cooldown_minutes(trigger: Trigger, now: DateTime<Utc>, last_request_at: Option<DateTime<Utc>>) -> Option<i64> {
    let left = Duration::minutes(MANUAL_COOLDOWN_MIN) - (now - last_request_at?);
    (trigger == Trigger::Manual && left > Duration::zero()).then(|| (left.num_seconds() as f64 / 60.0).ceil() as i64)
}

pub fn cooldown_message(mins: i64) -> String {
    format!("Already up to date. Try again in {mins} minute{}.", if mins == 1 { "" } else { "s" })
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
    }
}

pub fn backfill_window(b: &Backfill) -> Window {
    Window { start: b.next_end - Duration::days(MAX_WINDOW_DAYS), finish: b.next_end }
}

pub fn advance_backfill(b: &Backfill, txn_count: i64, now: DateTime<Utc>) -> Backfill {
    let start = backfill_window(b).start;
    let streak = if txn_count == 0 { b.empty_streak + 1 } else { 0 };
    let too_old = start <= b.started_at - Duration::days(365 * BACKFILL_MAX_YEARS);
    let done = streak >= BACKFILL_EMPTY_WINDOWS || too_old;
    Backfill {
        status: if done { "done".into() } else { "running".into() },
        next_end: start,
        empty_streak: streak,
        windows_fetched: b.windows_fetched + 1,
        txns_seen: b.txns_seen + txn_count,
        started_at: b.started_at,
        finished_at: if done { Some(now) } else { b.finished_at },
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
        let tz = chrono_tz::UTC;
        assert!(blocked_reason(Trigger::Cron, now, 16, None, tz).unwrap().contains("16 of 16"));
        assert!(blocked_reason(Trigger::Cron, now, 3, None, tz).is_none());
        assert_eq!(cooldown_minutes(Trigger::Manual, now, Some(now - Duration::minutes(2))), Some(13));
        assert_eq!(cooldown_minutes(Trigger::Manual, now, Some(now - Duration::minutes(15))), None);
        assert_eq!(cooldown_minutes(Trigger::Cron, now, Some(now - Duration::minutes(2))), None);
    }

    #[test]
    fn backfill_stops_after_two_empty_windows() {
        let now = Utc::now();
        let b = advance_backfill(&start_backfill(now), 10, now);
        assert!(b.running());
        let b = advance_backfill(&b, 0, now);
        assert!(b.running());
        let b = advance_backfill(&b, 0, now);
        assert!(!b.running());
        assert_eq!(b.windows_fetched, 3);
    }
}
