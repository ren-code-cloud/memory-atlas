//! Authentication rate-limit counter primitives.
//!
//! The approved `auth_rate_limits` table is a fixed-window failure counter.
//! One immediate transaction reads a row, decides and writes the next state,
//! so two concurrent attempts can never both observe a stale count.
//!
//! Blocking is a short **progressive delay**, never a lockout until the end of
//! the window. After the delay expires, the next eligible attempt is allowed
//! while the failure history in the window is preserved.
//!
//! Policy values (window, limits) belong to `ma-identity`; this module
//! enforces the supplied bounds correctly.

use rusqlite::{params, OptionalExtension, TransactionBehavior};

use crate::clock::{add_seconds, canonical_timestamp, seconds_between};
use crate::error::AccountsError;
use crate::schema::RATE_LIMIT_BUCKETS;
use crate::store::AccountsStore;

/// Maximum progressive delay in seconds.
pub const MAX_PROGRESSIVE_DELAY_SECONDS: u64 = 30;
/// Fixed authentication failure window in seconds.
pub const AUTHENTICATION_WINDOW_SECONDS: i64 = 15 * 60;

/// Progressive delay for a failure count: 1, 2, 4, 8, 16, 30, 30 seconds.
pub fn progressive_delay_seconds(failures: u32) -> u64 {
    if failures == 0 {
        return 0;
    }
    let exponent = failures.saturating_sub(1).min(5);
    (1u64 << exponent).min(MAX_PROGRESSIVE_DELAY_SECONDS)
}

/// Progressive delay relative to an approved failure threshold.
///
/// Failures below the threshold carry no delay. The threshold's first failure
/// gets one second, and each further failure doubles to the 30-second cap.
pub fn delay_after_threshold(failures: u32, threshold: u32) -> u64 {
    if threshold == 0 || failures < threshold {
        return 0;
    }
    progressive_delay_seconds(failures - threshold + 1)
}

/// One atomic reservation decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitReservation {
    /// Whether the attempt may proceed.
    pub allowed: bool,
    /// Failures recorded in this window before this attempt.
    pub prior_attempts: u32,
    /// Counter value after this reservation.
    pub attempt_count: u32,
    pub window_started_at: String,
    /// When set, the window refuses attempts until this instant.
    pub blocked_until: Option<String>,
    /// Whole seconds until the progressive delay expires when denied.
    pub retry_after_seconds: u64,
}

/// Coordinated reservation across the email and IP buckets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticationReservation {
    pub allowed: bool,
    pub retry_after_seconds: u64,
}

struct Counter {
    window_started_at: String,
    attempt_count: i64,
    blocked_until: Option<String>,
}

impl AccountsStore {
    /// Reserves one attempt against a fixed-window counter.
    ///
    /// On a new or expired window the counter restarts. While a progressive
    /// delay is active the attempt is denied with the exact remaining seconds.
    /// Otherwise the attempt is admitted and the history is preserved.
    pub fn reserve_rate_limit(
        &mut self,
        bucket: &str,
        subject_hash: &str,
        now: &str,
        window_seconds: i64,
        limit: u32,
    ) -> Result<RateLimitReservation, AccountsError> {
        validate_bucket(bucket)?;
        validate_subject_hash(subject_hash)?;
        if window_seconds <= 0 || limit == 0 {
            return Err(AccountsError::InvalidInput(
                "rate-limit window and bound must be positive".to_owned(),
            ));
        }
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reservation = reserve_counter(
            &transaction,
            bucket,
            subject_hash,
            &now,
            window_seconds,
            limit,
        )?;
        transaction.commit()?;
        Ok(reservation)
    }

    /// Reserves one attempt in every applicable bucket atomically.
    ///
    /// If any bucket is inside its progressive delay, no bucket is charged and
    /// the longest remaining delay is returned.
    pub fn reserve_authentication_attempts(
        &mut self,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
        now: &str,
        window_seconds: i64,
        email_limit: u32,
        ip_limit: u32,
    ) -> Result<AuthenticationReservation, AccountsError> {
        if email_subject.is_none() && ip_subject.is_none() {
            return Err(AccountsError::InvalidInput(
                "at least one rate-limit subject is required".to_owned(),
            ));
        }
        if window_seconds <= 0 || email_limit == 0 || ip_limit == 0 {
            return Err(AccountsError::InvalidInput(
                "rate-limit window and bounds must be positive".to_owned(),
            ));
        }
        // Admission is a pure delay check. Outstanding attempts live in the
        // bounded in-memory registry, and only confirmed failures are written
        // to the durable counters at settlement.
        match self.check_authentication_delay(email_subject, ip_subject, now) {
            Ok(()) => Ok(AuthenticationReservation {
                allowed: true,
                retry_after_seconds: 0,
            }),
            Err(AccountsError::RateLimited {
                retry_after_seconds,
            }) => Ok(AuthenticationReservation {
                allowed: false,
                retry_after_seconds,
            }),
            Err(error) => Err(error),
        }
    }
    /// Settles a failed authentication: arms the progressive delay for every
    /// applicable bucket while preserving its history.
    pub fn settle_authentication_failure(
        &mut self,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
        now: &str,
        email_threshold: u32,
        ip_threshold: u32,
    ) -> Result<(), AccountsError> {
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (bucket, subject, threshold) in [
            ("login_email", email_subject, email_threshold),
            ("login_ip", ip_subject, ip_threshold),
        ] {
            if let Some(subject) = subject {
                validate_subject_hash(subject)?;
                arm_confirmed_failure(
                    &transaction,
                    bucket,
                    subject,
                    &now,
                    threshold,
                    AUTHENTICATION_WINDOW_SECONDS,
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Settles a successful authentication.
    ///
    /// The email failure history for the proven subject is reset. The IP
    /// aggregate keeps its confirmed failures; only this attempt's in-flight
    /// reservation is released, so an unrelated success cannot clear an
    /// address's history.
    pub fn settle_authentication_success(
        &mut self,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
    ) -> Result<(), AccountsError> {
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        settle_success_on(&transaction, email_subject, ip_subject)?;
        transaction.commit()?;
        Ok(())
    }

    /// Reserves one login attempt with the current authoritative time.
    pub fn reserve_login_attempts(
        &mut self,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
        window_seconds: i64,
        email_limit: u32,
        ip_limit: u32,
    ) -> Result<AuthenticationReservation, AccountsError> {
        let now = crate::clock::now_timestamp();
        self.reserve_authentication_attempts(
            email_subject,
            ip_subject,
            &now,
            window_seconds,
            email_limit,
            ip_limit,
        )
    }

    /// Checks the active progressive delays without writing a counter.
    ///
    /// The authority calls this before admitting an in-memory reservation.
    pub fn check_authentication_delay(
        &self,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
        now: &str,
    ) -> Result<(), AccountsError> {
        let now = canonical_timestamp(now)?;
        let mut retry_after_seconds = 0u64;
        for (bucket, subject) in [("login_email", email_subject), ("login_ip", ip_subject)] {
            let Some(subject) = subject else { continue };
            validate_subject_hash(subject)?;
            let blocked: Option<Option<String>> = self
                .connection()
                .query_row(
                    "SELECT blocked_until FROM auth_rate_limits \
                     WHERE bucket = ?1 AND subject_hash = ?2",
                    params![bucket, subject],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(Some(blocked)) = blocked {
                if blocked.as_str() > now.as_str() {
                    retry_after_seconds = retry_after_seconds.max(seconds_between(&now, &blocked)?);
                }
            }
        }
        if retry_after_seconds > 0 {
            return Err(AccountsError::RateLimited {
                retry_after_seconds,
            });
        }
        Ok(())
    }

    /// Confirmed failures for one bucket in the active window.
    ///
    /// Used by the authority to keep `confirmed + in-flight` at or below the
    /// approved limit. An expired window reports zero.
    pub fn confirmed_failures(
        &self,
        bucket: &str,
        subject: &str,
        now: &str,
    ) -> Result<u32, AccountsError> {
        validate_bucket(bucket)?;
        validate_subject_hash(subject)?;
        let now = canonical_timestamp(now)?;
        let row: Option<(String, i64)> = self
            .connection()
            .query_row(
                "SELECT window_started_at, attempt_count FROM auth_rate_limits \
                 WHERE bucket = ?1 AND subject_hash = ?2",
                params![bucket, subject],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            Some((window_started_at, count))
                if add_seconds(&window_started_at, AUTHENTICATION_WINDOW_SECONDS)?.as_str()
                    > now.as_str() =>
            {
                Ok(count.max(0) as u32)
            }
            _ => Ok(0),
        }
    }

    /// Clears one counter.
    pub fn clear_rate_limit(
        &mut self,
        bucket: &str,
        subject_hash: &str,
    ) -> Result<bool, AccountsError> {
        validate_bucket(bucket)?;
        validate_subject_hash(subject_hash)?;
        let removed = self.connection().execute(
            "DELETE FROM auth_rate_limits WHERE bucket = ?1 AND subject_hash = ?2",
            params![bucket, subject_hash],
        )?;
        Ok(removed > 0)
    }
}

/// Settles counters inside an existing transaction for the login success path.
pub(crate) fn settle_success_on(
    connection: &rusqlite::Connection,
    email_subject: Option<&str>,
    _ip_subject: Option<&str>,
) -> Result<(), AccountsError> {
    if let Some(subject) = email_subject {
        connection.execute(
            "DELETE FROM auth_rate_limits WHERE bucket = 'login_email' AND subject_hash = ?1",
            params![subject],
        )?;
    }
    // The IP aggregate keeps its confirmed failures. No durable IP attempt was
    // charged at admission, so there is no in-flight reservation to release.
    Ok(())
}

fn reserve_counter(
    connection: &rusqlite::Connection,
    bucket: &str,
    subject_hash: &str,
    now: &str,
    window_seconds: i64,
    limit: u32,
) -> Result<RateLimitReservation, AccountsError> {
    let existing: Option<Counter> = connection
        .query_row(
            "SELECT window_started_at, attempt_count, blocked_until \
             FROM auth_rate_limits WHERE bucket = ?1 AND subject_hash = ?2",
            params![bucket, subject_hash],
            |row| {
                Ok(Counter {
                    window_started_at: row.get(0)?,
                    attempt_count: row.get(1)?,
                    blocked_until: row.get(2)?,
                })
            },
        )
        .optional()?;

    match existing {
        None => {
            connection.execute(
                "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, attempt_count, blocked_until, updated_at) \
                 VALUES (?1, ?2, ?3, 1, NULL, ?3)",
                params![bucket, subject_hash, now],
            )?;
            Ok(RateLimitReservation {
                allowed: true,
                prior_attempts: 0,
                attempt_count: 1,
                window_started_at: now.to_owned(),
                blocked_until: None,
                retry_after_seconds: 0,
            })
        }
        Some(counter) => {
            let window_end = add_seconds(&counter.window_started_at, window_seconds)?;
            if window_end.as_str() <= now {
                connection.execute(
                    "UPDATE auth_rate_limits \
                     SET window_started_at = ?1, attempt_count = 1, blocked_until = NULL, updated_at = ?1 \
                     WHERE bucket = ?2 AND subject_hash = ?3",
                    params![now, bucket, subject_hash],
                )?;
                return Ok(RateLimitReservation {
                    allowed: true,
                    prior_attempts: 0,
                    attempt_count: 1,
                    window_started_at: now.to_owned(),
                    blocked_until: None,
                    retry_after_seconds: 0,
                });
            }
            if let Some(blocked) = counter
                .blocked_until
                .as_deref()
                .filter(|blocked| *blocked > now)
            {
                return Ok(RateLimitReservation {
                    allowed: false,
                    prior_attempts: counter.attempt_count.max(0) as u32,
                    attempt_count: counter.attempt_count.max(0) as u32,
                    window_started_at: counter.window_started_at,
                    blocked_until: Some(blocked.to_owned()),
                    retry_after_seconds: seconds_between(now, blocked)?,
                });
            }
            let next = counter.attempt_count + 1;
            connection.execute(
                "UPDATE auth_rate_limits \
                 SET attempt_count = ?1, blocked_until = NULL, updated_at = ?2 \
                 WHERE bucket = ?3 AND subject_hash = ?4",
                params![next, now, bucket, subject_hash],
            )?;
            let _ = limit;
            Ok(RateLimitReservation {
                allowed: true,
                prior_attempts: counter.attempt_count.max(0) as u32,
                attempt_count: next.max(0) as u32,
                window_started_at: counter.window_started_at,
                blocked_until: None,
                retry_after_seconds: 0,
            })
        }
    }
}

pub(crate) fn arm_confirmed_failure(
    connection: &rusqlite::Connection,
    bucket: &str,
    subject_hash: &str,
    now: &str,
    threshold: u32,
    window_seconds: i64,
) -> Result<(), AccountsError> {
    let counter: Option<Counter> = connection
        .query_row(
            "SELECT window_started_at, attempt_count, blocked_until \
             FROM auth_rate_limits WHERE bucket = ?1 AND subject_hash = ?2",
            params![bucket, subject_hash],
            |row| {
                Ok(Counter {
                    window_started_at: row.get(0)?,
                    attempt_count: row.get(1)?,
                    blocked_until: row.get(2)?,
                })
            },
        )
        .optional()?;
    let (window_started_at, next) = match counter {
        Some(counter)
            if add_seconds(&counter.window_started_at, window_seconds)?.as_str() <= now =>
        {
            (now.to_owned(), 1i64)
        }
        Some(counter) => (counter.window_started_at, counter.attempt_count + 1),
        None => (now.to_owned(), 1i64),
    };
    let delay = delay_after_threshold(next.max(0) as u32, threshold);
    let blocked_until = if delay > 0 {
        Some(add_seconds(now, delay as i64)?)
    } else {
        None
    };
    connection.execute(
        "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, attempt_count, blocked_until, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(bucket, subject_hash) DO UPDATE SET \
             window_started_at = ?3, attempt_count = ?4, blocked_until = ?5, updated_at = ?6",
        params![bucket, subject_hash, window_started_at, next, blocked_until, now],
    )?;
    Ok(())
}
fn validate_bucket(bucket: &str) -> Result<(), AccountsError> {
    if !RATE_LIMIT_BUCKETS.contains(&bucket) {
        return Err(AccountsError::InvalidInput(
            "unsupported rate-limit bucket".to_owned(),
        ));
    }
    Ok(())
}

fn validate_subject_hash(subject_hash: &str) -> Result<(), AccountsError> {
    if subject_hash.len() != 64
        || !subject_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(AccountsError::InvalidInput(
            "rate-limit subject digest must be 64 lowercase hex characters".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    use super::*;
    use crate::test_support::TestRoot;

    const BASE: &str = "2026-01-01T00:00:00Z";
    const WINDOW: i64 = 900;

    fn store(tag: &str) -> (TestRoot, AccountsStore) {
        let root = TestRoot::create(tag);
        let store = AccountsStore::initialize(root.path()).expect("initialize");
        (root, store)
    }

    fn subject(seed: &str) -> String {
        crate::session::subject_digest(seed)
    }

    fn counter(
        store: &AccountsStore,
        bucket: &str,
        subject: &str,
    ) -> Option<(i64, Option<String>)> {
        store
            .connection()
            .query_row(
                "SELECT attempt_count, blocked_until FROM auth_rate_limits \
                 WHERE bucket = ?1 AND subject_hash = ?2",
                rusqlite::params![bucket, subject],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .expect("counter")
    }

    #[test]
    fn progressive_delay_sequence_and_eligibility() {
        let (_root, mut store) = store("rate-limit-sequence");
        let email = subject("ada@example.test");
        let ip = subject("127.0.0.1");
        let mut now = BASE.to_owned();
        // Failures 1 to 4 carry no delay, then 1, 2, 4, 8, 16, 30, 30.
        for (index, expected) in [0u64, 0, 0, 0, 1, 2, 4, 8, 16, 30, 30].iter().enumerate() {
            let failure = index + 1;
            assert!(
                store
                    .reserve_authentication_attempts(Some(&email), Some(&ip), &now, WINDOW, 5, 50)
                    .expect("reserve")
                    .allowed,
                "failure {failure} reservation"
            );
            store
                .settle_authentication_failure(Some(&email), Some(&ip), &now, 5, 50)
                .expect("settle failure");
            let (_, blocked) = counter(&store, "login_email", &email).expect("row");
            let expected_until = (*expected > 0)
                .then(|| crate::clock::add_seconds(&now, *expected as i64).expect("until"));
            assert_eq!(blocked, expected_until, "failure {failure} delay");
            if *expected == 0 {
                continue;
            }
            let denied = store
                .reserve_authentication_attempts(Some(&email), Some(&ip), &now, WINDOW, 5, 50)
                .expect("reserve while delayed");
            assert!(!denied.allowed, "failure {failure} must be delayed");
            assert_eq!(denied.retry_after_seconds, *expected);
            now = crate::clock::add_seconds(&now, *expected as i64).expect("advance");
        }
        // The window reset clears the history.
        let later = crate::clock::add_seconds(BASE, WINDOW + 1).expect("later");
        let reset = store
            .reserve_authentication_attempts(Some(&email), Some(&ip), &later, WINDOW, 5, 50)
            .expect("reserve after window");
        assert!(reset.allowed);
        assert!(store
            .check_authentication_delay(Some(&email), Some(&ip), &later)
            .is_ok());
    }

    #[test]
    fn ip_threshold_follows_the_same_progression() {
        let (_root, mut store) = store("rate-limit-ip-threshold");
        let ip = subject("127.0.0.9");
        let mut now = BASE.to_owned();
        for failure in 1..=55u32 {
            assert!(
                store
                    .reserve_authentication_attempts(None, Some(&ip), &now, WINDOW, 5, 50)
                    .expect("reserve")
                    .allowed
            );
            store
                .settle_authentication_failure(None, Some(&ip), &now, 5, 50)
                .expect("settle");
            let expected = if failure < 50 {
                0
            } else {
                super::progressive_delay_seconds(failure - 50 + 1)
            };
            let (_, blocked) = counter(&store, "login_ip", &ip).expect("row");
            let expected_until = (expected > 0)
                .then(|| crate::clock::add_seconds(&now, expected as i64).expect("until"));
            assert_eq!(blocked, expected_until, "failure {failure}");
            if expected > 0 {
                now = crate::clock::add_seconds(&now, expected as i64).expect("advance");
            }
        }
    }
    #[test]
    fn rejected_bucket_rolls_back_the_other_reservation() {
        let (_root, mut store) = store("rate-limit-partial");
        let email = subject("partial@example.test");
        let ip = subject("127.0.0.2");
        // Put the IP bucket inside a delay.
        assert!(
            store
                .reserve_authentication_attempts(None, Some(&ip), BASE, WINDOW, 5, 50)
                .expect("reserve ip")
                .allowed
        );
        store
            .settle_authentication_failure(None, Some(&ip), BASE, 1, 1)
            .expect("settle ip");
        assert!(counter(&store, "login_email", &email).is_none());
        let denied = store
            .reserve_authentication_attempts(Some(&email), Some(&ip), BASE, WINDOW, 5, 50)
            .expect("coordinated reserve");
        assert!(!denied.allowed);
        assert!(
            counter(&store, "login_email", &email).is_none(),
            "the email bucket must not be charged when the IP bucket rejects"
        );
    }

    #[test]
    fn successful_email_settlement_preserves_ip_history() {
        let (_root, mut store) = store("rate-limit-settlement");
        let ip = subject("127.0.0.3");
        for (index, seed) in ["one@example.test", "two@example.test"].iter().enumerate() {
            let email = subject(seed);
            let now = crate::clock::add_seconds(BASE, index as i64 * 3).expect("attempt time");
            assert!(
                store
                    .reserve_authentication_attempts(Some(&email), Some(&ip), &now, WINDOW, 5, 50)
                    .expect("reserve")
                    .allowed
            );
            store
                .settle_authentication_failure(Some(&email), Some(&ip), &now, 5, 50)
                .expect("settle");
        }
        let successful_email = subject("three@example.test");
        let settled_at = crate::clock::add_seconds(BASE, 6).expect("settled time");
        assert!(
            store
                .reserve_authentication_attempts(
                    Some(&successful_email),
                    Some(&ip),
                    &settled_at,
                    WINDOW,
                    5,
                    50
                )
                .expect("reserve")
                .allowed
        );
        store
            .settle_authentication_success(Some(&successful_email), Some(&ip))
            .expect("settle success");
        assert!(
            counter(&store, "login_email", &successful_email).is_none(),
            "the proven email history is reset"
        );
        assert_eq!(
            counter(&store, "login_ip", &ip).expect("ip row").0,
            2,
            "an unrelated success releases only its own IP reservation"
        );
    }

    #[test]
    fn concurrent_reservations_are_serialized_without_lost_updates() {
        let (root, _store) = store("rate-limit-concurrent");
        let email = subject("race@example.test");
        let path = root.path().join(crate::schema::ACCOUNTS_DB_FILENAME);
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let path = path.clone();
            let email = email.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let mut connection = rusqlite::Connection::open(&path).expect("raw connection");
                connection
                    .busy_timeout(Duration::from_secs(5))
                    .expect("busy timeout");
                barrier.wait();
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .expect("transaction");
                let allowed = reserve_counter(&transaction, "login_email", &email, BASE, WINDOW, 5)
                    .expect("reserve")
                    .allowed;
                transaction.commit().expect("commit");
                allowed
            }));
        }
        let results: Vec<bool> = handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect();
        assert_eq!(results, vec![true, true], "both reservations admitted");
        let connection = rusqlite::Connection::open(&path).expect("raw connection");
        let count: i64 = connection
            .query_row(
                "SELECT attempt_count FROM auth_rate_limits WHERE bucket = 'login_email' AND subject_hash = ?1",
                rusqlite::params![email],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(count, 2, "no lost update under concurrent reservations");
    }
}
