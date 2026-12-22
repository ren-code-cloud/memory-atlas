//! Canonical UTC timestamp handling for time-bounded accounts operations.
//!
//! Every persisted timestamp uses the schema's canonical form
//! `YYYY-MM-DDTHH:MM:SSZ`. Because the form is fixed-width UTC, lexicographic
//! order is chronological order, so SQL comparisons and Rust comparisons
//! agree.

use chrono::{DateTime, Duration, Utc};

use crate::error::AccountsError;

/// Current UTC instant in canonical schema form.
pub fn now_timestamp() -> String {
    format_timestamp(chrono::Utc::now())
}

/// Parses one timestamp and returns it in canonical form.
pub fn canonical_timestamp(value: &str) -> Result<String, AccountsError> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .map(|timestamp| timestamp.with_timezone(&Utc))
        .map_err(|_| AccountsError::InvalidInput("timestamp is not RFC 3339 UTC".to_owned()))?;
    Ok(format_timestamp(parsed))
}

/// Formats one instant as the canonical schema timestamp.
pub(crate) fn format_timestamp(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Adds whole seconds to a canonical timestamp.
pub fn add_seconds(value: &str, seconds: i64) -> Result<String, AccountsError> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .map(|timestamp| timestamp.with_timezone(&Utc))
        .map_err(|_| AccountsError::InvalidInput("timestamp is not RFC 3339 UTC".to_owned()))?;
    Ok(format_timestamp(parsed + Duration::seconds(seconds)))
}

/// Whole seconds from `start` to `end`, never negative.
pub(crate) fn seconds_between(start: &str, end: &str) -> Result<u64, AccountsError> {
    let start = DateTime::parse_from_rfc3339(start)
        .map_err(|_| AccountsError::InvalidInput("timestamp is not RFC 3339 UTC".to_owned()))?;
    let end = DateTime::parse_from_rfc3339(end)
        .map_err(|_| AccountsError::InvalidInput("timestamp is not RFC 3339 UTC".to_owned()))?;
    Ok((end - start).num_seconds().max(0) as u64)
}

/// The earlier of two canonical timestamps.
pub(crate) fn earliest<'a>(left: &'a str, right: &'a str) -> &'a str {
    if left <= right {
        left
    } else {
        right
    }
}

#[cfg(test)]
mod tests {
    use super::{add_seconds, canonical_timestamp, earliest, seconds_between};

    #[test]
    fn timestamps_round_trip_and_order_chronologically() {
        let now = canonical_timestamp("2026-12-18T01:02:03Z").expect("canonical");
        assert_eq!(now, "2026-12-18T01:02:03Z");
        let later = add_seconds(&now, 90).expect("add");
        assert_eq!(later, "2026-12-18T01:03:33Z");
        assert!(later > now);
        assert_eq!(seconds_between(&now, &later).expect("diff"), 90);
        assert_eq!(earliest(&now, &later), now);
    }

    #[test]
    fn malformed_timestamps_are_rejected() {
        assert!(canonical_timestamp("tomorrow").is_err());
        assert!(canonical_timestamp("").is_err());
    }
}
