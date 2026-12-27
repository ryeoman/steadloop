//! Decides why a CLI run failed, using only what the CLI itself reported.
//!
//! The kinds returned here have lasting effects: a rate limit starts a cooldown, and auth or
//! billing errors take a provider out until it is reset. Text written by the agent (replies, tool
//! calls, tool output) must therefore never reach the matching below.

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

#[cfg(test)]
mod tests {
    use super::*;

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
