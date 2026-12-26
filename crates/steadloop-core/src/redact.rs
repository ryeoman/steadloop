/// Redact common API keys, Bearer tokens, and PEM private key blocks from text
/// before persisting or broadcasting execution events.
pub fn redact_secrets(input: &str) -> String {
    let mut out = redact_pem_blocks(input);
    out = redact_bearer_tokens(&out);
    for prefix in [
        "sk-ant-",
        "sk-",
        "AIza",
        "ghp_",
        "gho_",
        "github_pat_",
    ] {
        out = redact_prefixed_token(&out, prefix);
    }
    out
}

/// Truncate a UTF-8 string cleanly at a valid char boundary so its byte length
/// does not exceed `max_bytes`.
pub fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let suffix = "...[truncated]";
    if max_bytes <= suffix.len() {
        let mut end = max_bytes;
        while end > 0 && !input.is_char_boundary(end) {
            end -= 1;
        }
        return input[..end].to_string();
    }
    let mut end = max_bytes - suffix.len();
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &input[..end], suffix)
}

fn redact_pem_blocks(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(begin_idx) = rest.find("-----BEGIN ") {
        result.push_str(&rest[..begin_idx]);
        let after_begin = &rest[begin_idx..];
        if let Some(line_end) = after_begin.find("-----")
            && let Some(header_end) = after_begin[line_end + 5..].find("-----")
        {
            let header_slice = &after_begin[..line_end + 5 + header_end + 5];
            if header_slice.contains("PRIVATE KEY")
                && let Some(end_marker) = after_begin.find("-----END ")
                && let Some(tail_close) = after_begin[end_marker + 9..].find("-----")
            {
                result.push_str("[REDACTED_PRIVATE_KEY]");
                rest = &after_begin[end_marker + 9 + tail_close + 5..];
                continue;
            }
        }
        result.push_str("-----BEGIN ");
        rest = &rest[begin_idx + "-----BEGIN ".len()..];
    }
    result.push_str(rest);
    result
}

fn redact_bearer_tokens(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = find_ascii_case_insensitive(rest, "bearer ") {
        result.push_str(&rest[..idx]);
        let prefix_len = "bearer ".len();
        result.push_str(&rest[idx..idx + prefix_len]);
        let after = &rest[idx + prefix_len..];
        let tok_len = after
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b',' | b')' | b'}'))
            .count();
        if tok_len > 0 {
            result.push_str("[REDACTED]");
            rest = &after[tok_len..];
        } else {
            rest = after;
        }
    }
    result.push_str(rest);
    result
}

fn redact_prefixed_token(input: &str, prefix: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        result.push_str(&rest[..idx]);
        let after_prefix = &rest[idx + prefix.len()..];
        let tok_len = after_prefix
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            .count();
        if tok_len >= 8 {
            result.push_str("[REDACTED]");
            rest = &after_prefix[tok_len..];
        } else {
            result.push_str(prefix);
            rest = after_prefix;
        }
    }
    result.push_str(rest);
    result
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len())
        .position(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_api_keys_bearer_and_pem() {
        let raw = "Authorization: Bearer super_secret_token_123\n\
                   key=sk-ant-api03-abcdef1234567890\n\
                   other=sk-proj1234567890\n\
                   g=AIzaSyDummyKey1234567890\n\
                   gh=ghp_1234567890abcdef\n\
                   gho=gho_1234567890abcdef\n\
                   pat=github_pat_1234567890abcdef\n\
                   -----BEGIN RSA PRIVATE KEY-----\nMIIE...\n-----END RSA PRIVATE KEY-----";
        let clean = redact_secrets(raw);
        assert!(!clean.contains("super_secret_token_123"));
        assert!(!clean.contains("abcdef1234567890"));
        assert!(!clean.contains("proj1234567890"));
        assert!(!clean.contains("AIzaSyDummyKey"));
        assert!(!clean.contains("ghp_1234567890"));
        assert!(!clean.contains("gho_1234567890"));
        assert!(!clean.contains("github_pat_1234567890"));
        assert!(!clean.contains("MIIE..."));
        assert!(clean.contains("Bearer [REDACTED]"));
        assert!(clean.contains("[REDACTED_PRIVATE_KEY]"));
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let s = "hello 😀 world";
        let t = truncate_utf8(s, 8);
        assert!(t.len() <= 8);
        let long = "a".repeat(100);
        let t2 = truncate_utf8(&long, 30);
        assert!(t2.len() <= 30);
        assert!(t2.ends_with("...[truncated]"));
    }
}
