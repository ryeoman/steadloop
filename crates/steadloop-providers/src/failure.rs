//! Decides why a CLI run failed, using only what the CLI itself reported.
//!
//! The kinds returned here have lasting effects: a rate limit starts a cooldown, and auth or
//! billing errors take a provider out until it is reset. Text written by the agent (replies, tool
//! calls, tool output) must therefore never reach the matching below.

use chrono::{DateTime, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc};
use serde_json::Value;
use steadloop_core::FailureKind;

/// An error the CLI reported in a dedicated error field of its machine-readable output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportedError {
    /// Machine-readable category, such as Claude's `rate_limit`.
    pub code: Option<String>,
    pub http_status: Option<u16>,
    /// Error text written by the CLI or its API, never by the agent.
    pub message: String,
}

impl ReportedError {
    pub(crate) fn kind(&self) -> Option<FailureKind> {
        self.code
            .as_deref()
            .and_then(kind_from_code)
            .or_else(|| self.http_status.and_then(kind_from_status))
            .or_else(|| kind_from_error_text(&self.message))
    }

    /// Parses the `AGY_ERROR: {...}` line that agy prints to stderr when a request fails.
    pub(crate) fn from_agy_stderr(line: &str) -> Option<Self> {
        let json = line.trim().strip_prefix("AGY_ERROR:")?;
        let val: Value = serde_json::from_str(json.trim()).ok()?;
        val.as_object()?;
        let text = |key: &str| val.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            code: text("status"),
            http_status: val.get("error_code").and_then(as_status),
            message: text("short_error").unwrap_or_default(),
        })
    }
}

pub(crate) fn as_status(val: &Value) -> Option<u16> {
    val.as_u64().and_then(|n| u16::try_from(n).ok())
}

/// Classifies a failed run.
///
/// `reported` is the CLI's structured error and wins when present. `stderr` is only consulted when
/// the agent never started: by then nothing in it can come from the agent, and once a run is under
/// way the CLIs report failures in their structured output instead.
pub fn classify_cli_failure(
    exit_code: Option<i32>,
    reported: Option<&ReportedError>,
    agent_started: bool,
    stderr: &str,
) -> FailureKind {
    let kind = match reported {
        Some(error) => error.kind(),
        None if !agent_started => kind_from_stderr(stderr),
        None => None,
    };
    kind.unwrap_or(if exit_code.is_none() {
        FailureKind::CliCrash
    } else {
        FailureKind::ToolOrTaskFailure
    })
}

fn kind_from_code(code: &str) -> Option<FailureKind> {
    Some(match code.to_ascii_lowercase().as_str() {
        "rate_limit" | "resource_exhausted" => FailureKind::RateLimit,
        "authentication_failed" | "oauth_org_not_allowed" | "unauthenticated" => {
            FailureKind::AuthError
        }
        "billing_error" => FailureKind::BillingError,
        "model_not_found" => FailureKind::ModelUnavailable,
        "prompt_too_long" => FailureKind::ContextExhausted,
        "server_error" | "overloaded" | "unavailable" => FailureKind::TransientNetwork,
        // Claude's own limits on a run, such as `error_max_turns`.
        code if code.starts_with("error_") => FailureKind::ToolOrTaskFailure,
        _ => return None,
    })
}

fn kind_from_status(status: u16) -> Option<FailureKind> {
    Some(match status {
        401 => FailureKind::AuthError,
        402 => FailureKind::BillingError,
        413 => FailureKind::ContextExhausted,
        429 => FailureKind::RateLimit,
        408 | 500..=599 => FailureKind::TransientNetwork,
        _ => return None,
    })
}

/// Finds a status in text like `unexpected status 401` or `(code 429)`. A bare number is ignored.
fn status_in_text(lower: &str) -> Option<u16> {
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.windows(2).find_map(|pair| {
        let labelled = matches!(pair[0], "status" | "code" | "http" | "error");
        (labelled && pair[1].len() == 3)
            .then(|| pair[1].parse().ok())
            .flatten()
    })
}

fn kind_from_error_text(text: &str) -> Option<FailureKind> {
    let lower = text.to_ascii_lowercase();
    let has = |phrases: &[&str]| phrases.iter().any(|p| lower.contains(p));

    if has(&["insufficient_quota", "billing_error"]) {
        return Some(FailureKind::BillingError);
    }
    if let Some(kind) = status_in_text(&lower).and_then(kind_from_status) {
        return Some(kind);
    }
    if has(&["resource_exhausted"]) {
        Some(FailureKind::RateLimit)
    } else if has(&[
        "credit balance",
        "out of credits",
        "spend cap",
        "plan and billing",
        "to use codex with your chatgpt plan",
    ]) {
        Some(FailureKind::BillingError)
    } else if has(&[
        "rate_limit",
        "rate limit",
        "too many requests",
        "usage limit",
        "quota exceeded",
        "quota reached",
    ]) {
        Some(FailureKind::RateLimit)
    } else if has(&[
        "authentication_failed",
        "authentication required",
        "auth required",
        "unauthorized",
        "not logged in",
        "please login",
        "please log in",
        "sign in again",
    ]) {
        Some(FailureKind::AuthError)
    } else if has(&[
        "model_not_found",
        "unknown model",
        "invalid model",
        "model unavailable",
    ]) || (lower.contains("the model `") && lower.contains("does not exist"))
    {
        Some(FailureKind::ModelUnavailable)
    } else if has(&[
        "context length",
        "context_length",
        "context window",
        "context_exhausted",
        "prompt is too long",
    ]) {
        Some(FailureKind::ContextExhausted)
    } else if has(&[
        "econnreset",
        "econnrefused",
        "etimedout",
        "enotfound",
        "connection refused",
        "connection reset",
        "connection failed",
        "error sending request",
        "stream disconnected",
        "network error",
        "dns error",
        "at capacity",
        "overloaded",
    ]) {
        Some(FailureKind::TransientNetwork)
    } else {
        None
    }
}

/// The fatal error comes last, so read upwards. Warnings and timestamped log lines describe
/// problems the CLI carried on from, such as an MCP server that needs a login.
fn kind_from_stderr(stderr: &str) -> Option<FailureKind> {
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| {
            let is_warning = line
                .get(..4)
                .is_some_and(|start| start.eq_ignore_ascii_case("warn"));
            let is_log = line.starts_with(|c: char| c.is_ascii_digit());
            !is_warning && !is_log
        })
        .find_map(kind_from_error_text)
}

/// Finds when a usage limit ends in the CLI's message about it. `now` carries the time zone that
/// the CLI writes clock times in, which is the computer's own.
///
/// - Codex: `try again at 5:37 PM` for later today, or `try again at Dec 30th, 2026 3:21 PM`
/// - Antigravity: `Resets in 157h40m21s`
/// - APIs and older CLIs: `try again in 2 days 3 hours`
pub fn limit_reset_in_text<Tz: TimeZone>(text: &str, now: &DateTime<Tz>) -> Option<DateTime<Utc>> {
    // Only changes ASCII letters, so it can't move any character.
    let lower = text.to_ascii_lowercase();
    let after = |marker: &str| {
        let at = lower.find(marker)?;
        Some(lower[at + marker.len()..].trim_start())
    };
    if let Some(reset) = after("try again at").and_then(|rest| clock_time(rest, now)) {
        return Some(reset);
    }
    let wait = ["resets in", "reset after", "try again in"]
        .into_iter()
        .find_map(|marker| duration(after(marker)?))?;
    now.clone()
        .checked_add_signed(wait)
        .map(|at| at.with_timezone(&Utc))
}

fn clock_time<Tz: TimeZone>(text: &str, now: &DateTime<Tz>) -> Option<DateTime<Utc>> {
    let end = [" am", " pm"].iter().filter_map(|m| text.find(m)).min()? + 3;
    let words: Vec<&str> = text[..end].split_whitespace().collect();
    let local = match words.as_slice() {
        [time, half] => {
            let time = NaiveTime::parse_from_str(&format!("{time} {half}"), "%I:%M %p").ok()?;
            now.date_naive().and_time(time)
        }
        [month, day, year, time, half] => {
            let day = day.trim_end_matches(|c: char| !c.is_ascii_digit());
            let date = format!("{month} {day} {year} {time} {half}");
            NaiveDateTime::parse_from_str(&date, "%b %d %Y %I:%M %p").ok()?
        }
        _ => return None,
    };
    // The message leaves out the seconds, so the limit can last until the end of that minute.
    let local = local.checked_add_signed(TimeDelta::minutes(1))?;
    let reset = now.timezone().from_local_datetime(&local).latest()?;
    Some(reset.with_timezone(&Utc))
}

/// Reads a duration such as `157h40m21s`, `2 days 3 hours` or `1 hour and 5 minutes`.
fn duration(text: &str) -> Option<TimeDelta> {
    let mut rest = text;
    let mut total = None;
    loop {
        rest = rest.trim_start_matches([' ', ',']);
        rest = rest.strip_prefix("and ").unwrap_or(rest).trim_start();
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let Ok(amount) = rest[..digits].parse::<f64>() else {
            break;
        };
        let unit = rest[digits..].trim_start();
        let letters = unit
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(unit.len());
        let secs = match &unit[..letters] {
            "d" | "day" | "days" => 86_400.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            _ => break,
        };
        total = Some(total.unwrap_or(0.0) + amount * secs);
        rest = &unit[letters..];
    }
    // The cast saturates, and `try_seconds` refuses what is too large.
    total.and_then(|secs: f64| TimeDelta::try_seconds(secs.ceil() as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn limit_reset_times_are_read_from_cli_messages() {
        // 21:49 in Jakarta, which is 14:49 UTC.
        let now = FixedOffset::east_opt(7 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, 27, 21, 49, 30)
            .unwrap();
        for (message, expected) in [
            // codex-cli 0.180.0, captured from a local server that returned `usage_limit_reached`.
            (
                "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 11:37 PM.",
                "2026-12-27T16:38:00Z",
            ),
            (
                "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at Dec 30th, 2026 3:21 PM.",
                "2026-12-30T08:22:00Z",
            ),
            // From a user's report about Antigravity.
            (
                "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 157h40m21s.",
                "2027-01-03T04:29:51Z",
            ),
            (
                "Try again in 2 days 3 hours 5 minutes.",
                "2026-12-29T17:54:30Z",
            ),
            (
                "Please try again in 1 hour and 5 minutes",
                "2026-12-27T15:54:30Z",
            ),
            (
                "Rate limit reached. Please try again in 1.5s. Visit x.",
                "2026-12-27T14:49:32Z",
            ),
        ] {
            let expected: DateTime<Utc> = expected.parse().unwrap();
            assert_eq!(
                limit_reset_in_text(message, &now),
                Some(expected),
                "{message}"
            );
        }
    }

    #[test]
    fn messages_without_a_readable_time_have_no_reset() {
        let now = Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap();
        let huge = "9".repeat(400);
        for message in [
            "",
            "You’ve hit your usage limit. Try again later.",
            "try again at",
            "try again at noon, I am sure",
            "try again at Foo 30th, 2026 3:21 PM",
            "try again at 25:99 PM",
            "try again in a while",
            "resets in 5 parsecs",
            "İ try again in 5…",
            &format!("try again in {huge} days"),
            &format!("resets in {huge}{huge}s"),
        ] {
            assert_eq!(limit_reset_in_text(message, &now), None, "{message:.60}");
        }
    }

    fn from_stderr(stderr: &str) -> FailureKind {
        classify_cli_failure(Some(1), None, false, stderr)
    }

    fn from_message(message: &str) -> FailureKind {
        let error = ReportedError {
            message: message.to_string(),
            ..Default::default()
        };
        classify_cli_failure(Some(1), Some(&error), true, "")
    }

    #[test]
    fn startup_errors_on_stderr_are_classified() {
        for (stderr, expected) in [
            (
                // codex 0.180.0 without a login.
                "Reading additional input from stdin. Close stdin to start the turn.\nError: Not logged in. Run `codex login` or set CODEX_API_KEY.",
                FailureKind::AuthError,
            ),
            ("error: authentication required", FailureKind::AuthError),
            (
                "error: RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).",
                FailureKind::RateLimit,
            ),
            ("HTTP 429 rate_limit exceeded", FailureKind::RateLimit),
            (
                "billing_error: insufficient_quota",
                FailureKind::BillingError,
            ),
            (
                "error: unexpected argument '--foo'",
                FailureKind::ToolOrTaskFailure,
            ),
        ] {
            assert_eq!(from_stderr(stderr), expected, "{stderr}");
        }
    }

    #[test]
    fn reported_messages_are_classified() {
        for (message, expected) in [
            (
                "Individual quota reached. Please upgrade your subscription to increase your limits.",
                FailureKind::RateLimit,
            ),
            (
                "You exceeded your current quota, please check your plan and billing details. RESOURCE_EXHAUSTED",
                FailureKind::RateLimit,
            ),
            (
                "Your workspace is out of credits. Add credits to continue.",
                FailureKind::BillingError,
            ),
            (
                "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.",
                FailureKind::AuthError,
            ),
            (
                "Selected model is at capacity. Please try a different model.",
                FailureKind::TransientNetwork,
            ),
        ] {
            assert_eq!(from_message(message), expected, "{message}");
        }
    }

    #[test]
    fn bare_numbers_and_topic_words_do_not_match() {
        for message in [
            "failed to write src/line_429.rs",
            "could not apply patch at line 429",
            "tool `billing` is not registered",
            "invalid subscription handler in network/dns.rs",
        ] {
            assert_eq!(from_message(message), FailureKind::ToolOrTaskFailure);
            assert_eq!(from_stderr(message), FailureKind::ToolOrTaskFailure);
        }
    }

    #[test]
    fn stderr_is_ignored_once_the_agent_has_started() {
        let stderr = "permission denied: curl https://example.test # 429 too many requests";
        assert_eq!(
            classify_cli_failure(Some(1), None, true, stderr),
            FailureKind::ToolOrTaskFailure
        );
        assert_eq!(
            classify_cli_failure(None, None, true, stderr),
            FailureKind::CliCrash
        );
    }

    #[test]
    fn stderr_warnings_and_logs_are_not_the_failure() {
        let stderr = "WARNING: MCP server `x`: not logged in\n\
            2026-12-27T11:00:00Z ERROR mcp: 401 unauthorized\n\
            error: could not read the config file";
        assert_eq!(from_stderr(stderr), FailureKind::ToolOrTaskFailure);
    }

    #[test]
    fn agy_stderr_error_line_is_parsed() {
        let error = ReportedError::from_agy_stderr(
            r#"AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): ...","status":"RESOURCE_EXHAUSTED","error_code":429,"retryable":true}"#,
        )
        .unwrap();
        assert_eq!(error.http_status, Some(429));
        assert_eq!(error.kind(), Some(FailureKind::RateLimit));
        assert!(ReportedError::from_agy_stderr("AGY_ERROR: 429").is_none());
        assert!(ReportedError::from_agy_stderr("note: AGY_ERROR: {}").is_none());
    }
}
