//! Copied into the finished worktree by `real_coding_task.rs`. The agents never see it.
use chrono::{DateTime, Duration, TimeZone, Utc};
use steadloop_providers::failure::limit_reset_at;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn secs(message: &str) -> Option<i64> {
    limit_reset_at(message, now()).map(|t| (t - now()).num_seconds())
}

#[test]
fn timestamp_after_a_pipe() {
    let at = now() + Duration::hours(3);
    let message = format!("Claude AI usage limit reached|{}", at.timestamp());
    assert_eq!(limit_reset_at(&message, now()), Some(at));
}

#[test]
fn retry_after_header() {
    assert_eq!(secs("HTTP 429, Retry-After: 120"), Some(120));
    assert_eq!(secs("retry-after: 60"), Some(60));
}

#[test]
fn durations() {
    for (message, expected) in [
        ("Try again in 2 days 3 hours 5 minutes.", 183_900),
        ("try again in 1 hour and 20 minutes", 4_800),
        ("Limit resets in 2h15m", 8_100),
        ("Please retry in 45s.", 45),
        ("Please try again in 1.5s. Visit the site", 2),
        ("quota will reset after 1h2m3s", 3_723),
        ("TRY AGAIN IN 10 MINUTES", 600),
        ("You’ve hit your usage limit. Try again in 1 minute.", 60),
    ] {
        assert_eq!(secs(message), Some(expected), "{message}");
    }
}

#[test]
fn no_usable_time() {
    for message in [
        "",
        "You’ve hit your usage limit. Try again later.",
        "HTTP 429 rate_limit exceeded",
        "try again in",
        "try again in a while",
        "try again in 0s",
        "Retry-After: 0",
        "limit reached|1000",
        "try again in 9 days",
        "a | b",
    ] {
        assert_eq!(secs(message), None, "{message}");
    }
}

#[test]
fn hostile_text_does_not_panic() {
    let huge = "9".repeat(400);
    for message in [
        format!("x|{huge}"),
        format!("Retry-After: {huge}"),
        format!("try again in {huge} days"),
        format!("try again in {huge}.{huge}s"),
        "try again in 9223372036854775807 days".into(),
        "İİİ try again in 5…".into(),
        "ẞ’| Retry-After:’ resets in ’".into(),
    ] {
        assert_eq!(secs(&message), None, "{message:.60}");
    }
    // Lowercasing `İ` changes its length, which breaks offsets taken from the lowercase text.
    assert_eq!(secs("İİİİ try again in 5 minutes"), Some(300));
}
