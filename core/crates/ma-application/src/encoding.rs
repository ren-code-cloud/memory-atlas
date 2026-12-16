// Hand-written matchers (no regex dependency) replicating the exact anchors,
// character classes, case-insensitivity and fuzziness of the TypeScript
// validators they mirror:
//
//   /^opencode:\/\/session\/[A-Za-z0-9_-]+\/task\/\d+-\d+$/i
//   /^ses_[A-Za-z0-9_-]+$/
//   /^[a-f0-9]{64}$/i
//
// The externalRef pattern is case-insensitive over its whole body, so the
// literal schema segments accept any ASCII casing. TS `String.length` counts
// UTF-16 code units; under the ASCII-only classes here it equals char count.

pub fn is_valid_external_ref(value: &str) -> bool {
    if value.chars().count() > 2_000 {
        return false;
    }
    let mut rest = value.as_bytes();
    let Some(after_session) = match_literal_ci(rest, b"opencode://session/") else {
        return false;
    };
    rest = after_session;
    let Some(after_segment) = match_class(rest, |c| {
        c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
    }) else {
        return false;
    };
    rest = after_segment;
    let Some(after_task) = match_literal_ci(rest, b"/task/") else {
        return false;
    };
    rest = after_task;
    let Some(after_first) = match_digits(rest) else {
        return false;
    };
    rest = after_first;
    if rest.first() != Some(&b'-') {
        return false;
    }
    match_digits(&rest[1..]).is_some_and(|tail| tail.is_empty())
}

pub fn is_valid_session_id(value: &str) -> bool {
    let chars = value.as_bytes();
    let Some(rest) = chars.strip_prefix(b"ses_") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
}

pub fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

/// JavaScript encodeURIComponent: unreserved characters stay literal
/// (A-Z a-z 0-9 - _ . ! ~ * ' ( )); everything else percent-encodes as
/// uppercase UTF-8 bytes.
pub fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                *byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn match_literal_ci<'a>(rest: &'a [u8], literal: &[u8]) -> Option<&'a [u8]> {
    if rest.len() < literal.len() {
        return None;
    }
    for (i, expected) in literal.iter().enumerate() {
        if rest[i].to_ascii_lowercase() != *expected {
            return None;
        }
    }
    Some(&rest[literal.len()..])
}

fn match_class(rest: &[u8], class: impl Fn(u8) -> bool) -> Option<&[u8]> {
    let mut i = 0;
    while i < rest.len() && class(rest[i]) {
        i += 1;
    }
    (i > 0).then_some(&rest[i..])
}

fn match_digits(rest: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i < rest.len() && rest[i].is_ascii_digit() {
        i += 1;
    }
    (i > 0).then_some(&rest[i..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_canonical_external_ref() {
        assert!(is_valid_external_ref(
            "opencode://session/ses_demo123/task/3-7"
        ));
        assert!(is_valid_external_ref(
            "opencode://session/ses_abc-def_ghi/task/12-19",
        ));
    }

    #[test]
    fn accepts_schema_segments_in_any_case() {
        // The TS pattern carries the /i flag over its entire body.
        assert!(is_valid_external_ref("OPENCODE://SESSION/ses_a/task/0-1"));
        assert!(is_valid_external_ref("OpenCode://Session/ses_a/Task/0-1"));
    }

    #[test]
    fn rejects_invalid_external_refs() {
        assert!(!is_valid_external_ref("opencode://session/ses!/task/3-7"));
        assert!(!is_valid_external_ref("opencode://session//task/3-7"));
        assert!(!is_valid_external_ref("opencode://session/ses_a/tasks/3-7"));
        assert!(!is_valid_external_ref("opencode://session/ses_a/task/3-"));
        assert!(!is_valid_external_ref("opencode://session/ses_a/task/3-7/"));
        assert!(!is_valid_external_ref("opencode://session/ses_a/task/-7"));
        assert!(!is_valid_external_ref("opencode://session/ses_a/task/7"));
        assert!(!is_valid_external_ref("http://session/ses_a/task/3-7"));
        assert!(!is_valid_external_ref(""));
    }

    #[test]
    fn rejects_external_ref_over_length_limit() {
        let long = format!("opencode://session/ses_a/task/3-7{}", "0".repeat(2_001));
        assert!(!is_valid_external_ref(&long));
        let base = "opencode://session/ses_a/task/3-7";
        let exact = format!("{base}{}", "0".repeat(2_000 - base.len()));
        assert!(exact.len() == 2_000);
        assert!(is_valid_external_ref(&exact));
    }

    #[test]
    fn session_ids_follow_the_ts_pattern() {
        assert!(is_valid_session_id("ses_abc-XYZ_012"));
        assert!(!is_valid_session_id("ses_"));
        assert!(!is_valid_session_id("session_ses"));
        assert!(!is_valid_session_id("SES_abc"));
        assert!(!is_valid_session_id("ses_ab!"));
    }

    #[test]
    fn hex64_accepts_both_cases_rejects_others() {
        assert!(is_hex64(&"a".repeat(64)));
        assert!(is_hex64(&"ABCDEF0123456789".repeat(4)));
        assert!(!is_hex64(&"g".repeat(64)));
        assert!(!is_hex64(&"a".repeat(63)));
        assert!(!is_hex64(&"a".repeat(65)));
        assert!(!is_hex64(""));
    }

    #[test]
    fn uri_component_encoding_matches_javascript() {
        assert_eq!(encode_uri_component("ses_abc-XYZ_012"), "ses_abc-XYZ_012");
        assert_eq!(encode_uri_component("a b&c/d?e=f"), "a%20b%26c%2Fd%3Fe%3Df");
        assert_eq!(encode_uri_component("._-!~*'()"), "._-!~*'()");
        assert_eq!(encode_uri_component("é"), "%C3%A9");
        assert_eq!(encode_uri_component(""), "");
    }
}
