//! Pure auth rules: session lifetimes and rate limiting. No database access, so it is unit tested.

use chrono::{DateTime, Duration, Utc};

pub const SESSION_MAX_AGE_DAYS: i64 = 30;
pub const SESSION_IDLE_DAYS: i64 = 7;
/// "Keep me signed in on this device" (your own phone or computer). A passkey is still required to get a session at all.
pub const TRUSTED_MAX_AGE_DAYS: i64 = 90;
pub const TRUSTED_IDLE_DAYS: i64 = 30;

pub fn max_age_days(trusted: bool) -> i64 {
    if trusted { TRUSTED_MAX_AGE_DAYS } else { SESSION_MAX_AGE_DAYS }
}

pub fn idle_days(trusted: bool) -> i64 {
    if trusted { TRUSTED_IDLE_DAYS } else { SESSION_IDLE_DAYS }
}
/// How stale last_seen_at may get before it is written again.
pub const SESSION_TOUCH_MINUTES: i64 = 5;
pub const MAX_FAILURES: usize = 5;
pub const FAILURE_WINDOW_MINUTES: i64 = 15;
pub const BLOCK_MINUTES: i64 = 60;

pub fn lookback() -> Duration {
    Duration::minutes(FAILURE_WINDOW_MINUTES + BLOCK_MINUTES)
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionState {
    Valid,
    Expired,
    Idle,
}

pub fn session_state(expires_at: DateTime<Utc>, last_seen_at: DateTime<Utc>, trusted: bool, now: DateTime<Utc>) -> SessionState {
    if now >= expires_at {
        SessionState::Expired
    } else if now - last_seen_at >= Duration::days(idle_days(trusted)) {
        SessionState::Idle
    } else {
        SessionState::Valid
    }
}

pub fn touch(last_seen_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now - last_seen_at >= Duration::minutes(SESSION_TOUCH_MINUTES)
}

/// Blocked when 5 failures fall within any 15-minute window, until one hour
/// after the failure that completed that window. Returns when the block lifts.
pub fn blocked_until(failures: &[DateTime<Utc>], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let mut times = failures.to_vec();
    times.sort();
    let mut until: Option<DateTime<Utc>> = None;
    for w in times.windows(MAX_FAILURES) {
        if w[MAX_FAILURES - 1] - w[0] > Duration::minutes(FAILURE_WINDOW_MINUTES) {
            continue;
        }
        let lift = w[MAX_FAILURES - 1] + Duration::minutes(BLOCK_MINUTES);
        if lift > now && until.is_none_or(|u| lift > u) {
            until = Some(lift);
        }
    }
    until
}

/// A friendly default name for a passkey, from the browser's user agent.
pub fn device_label(ua: Option<&str>) -> &'static str {
    let Some(ua) = ua else { return "Passkey" };
    if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        "Mac"
    } else if ua.contains("Windows") {
        "Windows PC"
    } else if ua.contains("CrOS") {
        "Chromebook"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        "Passkey"
    }
}

/// "Safari on iPhone" style description for the sessions list.
pub fn describe_user_agent(ua: Option<&str>) -> String {
    let Some(s) = ua else { return "Unknown device".into() };
    let browser = if s.contains("Edg/") {
        "Edge"
    } else if s.contains("Firefox/") {
        "Firefox"
    } else if s.contains("Chrome/") || s.contains("CriOS/") {
        "Chrome"
    } else if s.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    match device_label(ua) {
        "Passkey" => browser.into(),
        d => format!("{browser} on {d}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_failures_in_fifteen_minutes_block_for_an_hour() {
        let t0 = Utc::now() - Duration::minutes(10);
        let four: Vec<_> = (0..4).map(|i| t0 + Duration::minutes(i)).collect();
        assert_eq!(blocked_until(&four, Utc::now()), None);
        let mut five = four.clone();
        five.push(t0 + Duration::minutes(5));
        assert_eq!(blocked_until(&five, Utc::now()), Some(t0 + Duration::minutes(65)));
        let spread: Vec<_> = (0..5).map(|i| t0 - Duration::minutes(10 * i)).collect();
        assert_eq!(blocked_until(&spread, Utc::now()), None);
    }

    #[test]
    fn sessions_expire_and_idle_out() {
        let now = Utc::now();
        assert_eq!(session_state(now + Duration::days(1), now, false, now), SessionState::Valid);
        assert_eq!(session_state(now, now, false, now), SessionState::Expired);
        assert_eq!(session_state(now + Duration::days(20), now - Duration::days(8), false, now), SessionState::Idle);
        // A trusted device stays signed in through a week away, but not a month.
        assert_eq!(session_state(now + Duration::days(60), now - Duration::days(8), true, now), SessionState::Valid);
        assert_eq!(session_state(now + Duration::days(60), now - Duration::days(31), true, now), SessionState::Idle);
        assert_eq!(describe_user_agent(Some("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0) Safari/604.1")), "Safari on iPhone");
    }
}
