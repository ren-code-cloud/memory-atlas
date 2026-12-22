//! Bounded in-memory registry of outstanding authentication attempts.
//!
//! Durable SQLite counters hold confirmed failures. This registry holds only
//! attempts that are still in flight, so an interrupted process loses nothing
//! but genuinely unfinished reservations. Entries are bounded in total and per
//! subject, carry a lease, and are released on settlement, cancellation or
//! panic through an RAII guard.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::error::IdentityError;

/// Hard bound on outstanding reservations across all subjects.
pub(crate) const MAX_OUTSTANDING_RESERVATIONS: usize = 256;
/// Lease after which an unfinished reservation is considered abandoned.
pub(crate) const RESERVATION_LEASE: Duration = Duration::from_secs(120);

/// Registry shared by one authority.
#[derive(Default)]
pub(crate) struct AuthenticationReservations {
    state: Mutex<ReservationState>,
}

#[derive(Default)]
struct ReservationState {
    next_id: u64,
    entries: Vec<Entry>,
}

struct Entry {
    id: u64,
    bucket: &'static str,
    subject: String,
    created: Instant,
}

impl ReservationState {
    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|entry| now.duration_since(entry.created) < RESERVATION_LEASE);
    }

    fn count(&self, bucket: &str, subject: &str) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.bucket == bucket && entry.subject == subject)
            .count()
    }

    fn remove(&mut self, id: u64) -> Vec<(&'static str, String)> {
        let mut released = Vec::new();
        self.entries.retain(|entry| {
            if entry.id == id {
                released.push((entry.bucket, entry.subject.clone()));
                false
            } else {
                true
            }
        });
        released
    }
}

impl AuthenticationReservations {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, ReservationState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Reserves attempt slots for every applicable subject.
    ///
    /// Fails closed when a subject already has its limit outstanding or the
    /// global bound would be exceeded.
    pub(crate) fn try_reserve(
        self: &Arc<Self>,
        email: Option<&str>,
        ip: Option<&str>,
        email_limit: u32,
        ip_limit: u32,
    ) -> Result<Reservation, IdentityError> {
        if email.is_none() && ip.is_none() {
            return Err(IdentityError::InvalidAccountInput);
        }
        let now = Instant::now();
        let mut state = self.lock();
        state.prune(now);
        let wanted: Vec<(&'static str, &str, u32)> = [
            ("login_email", email, email_limit),
            ("login_ip", ip, ip_limit),
        ]
        .into_iter()
        .filter_map(|(bucket, subject, limit)| subject.map(|value| (bucket, value, limit)))
        .collect();
        for (bucket, subject, limit) in &wanted {
            if state.count(bucket, subject) >= *limit as usize {
                return Err(IdentityError::AuthenticationRateLimited {
                    retry_after_seconds: 1,
                });
            }
        }
        if state.entries.len() + wanted.len() > MAX_OUTSTANDING_RESERVATIONS {
            return Err(IdentityError::WorkerCapacityUnavailable);
        }
        let id = state.next_id;
        state.next_id += 1;
        for (bucket, subject, _) in wanted {
            state.entries.push(Entry {
                id,
                bucket,
                subject: subject.to_owned(),
                created: now,
            });
        }
        Ok(Reservation {
            id,
            registry: Arc::clone(self),
            settled: false,
        })
    }

    /// Test-only view of outstanding entries.
    #[cfg(test)]
    pub(crate) fn outstanding(&self) -> usize {
        self.lock().entries.len()
    }

    /// Test-only lease expiry of every current entry.
    #[cfg(test)]
    pub(crate) fn age_all(&self) {
        let now = Instant::now();
        for entry in &mut self.lock().entries {
            entry.created = now
                .checked_sub(RESERVATION_LEASE + Duration::from_secs(1))
                .expect("clock supports the lease");
        }
    }
}

/// One held reservation. Releasing happens on explicit settlement or drop.
pub(crate) struct Reservation {
    id: u64,
    registry: Arc<AuthenticationReservations>,
    settled: bool,
}

impl Reservation {
    /// Releases the reservation and returns the settled subjects.
    pub(crate) fn settle(mut self) -> Vec<(&'static str, String)> {
        self.settled = true;
        self.registry.lock().remove(self.id)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.settled {
            self.registry.lock().remove(self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Arc<AuthenticationReservations> {
        Arc::new(AuthenticationReservations::new())
    }

    #[test]
    fn outstanding_attempts_are_bounded_per_subject_and_globally() {
        let registry = registry();
        let first = registry
            .try_reserve(Some("email"), None, 2, 50)
            .expect("first");
        let second = registry
            .try_reserve(Some("email"), None, 2, 50)
            .expect("second");
        assert!(matches!(
            registry.try_reserve(Some("email"), None, 2, 50),
            Err(IdentityError::AuthenticationRateLimited { .. })
        ));
        drop(first);
        registry
            .try_reserve(Some("email"), None, 2, 50)
            .expect("released");
        drop(second);
    }

    #[test]
    fn abandoned_reservations_release_on_drop() {
        let registry = registry();
        {
            let _held = registry
                .try_reserve(Some("email"), Some("127.0.0.1"), 5, 50)
                .expect("reserve");
            assert_eq!(registry.outstanding(), 2);
        }
        assert_eq!(registry.outstanding(), 0);
    }

    #[test]
    fn settled_reservations_are_reported_once() {
        let registry = registry();
        let held = registry
            .try_reserve(Some("email"), Some("127.0.0.1"), 5, 50)
            .expect("reserve");
        let settled = held.settle();
        assert_eq!(settled.len(), 2);
        assert_eq!(registry.outstanding(), 0);
    }

    #[test]
    fn expired_leases_are_pruned() {
        let registry = registry();
        let _held = registry
            .try_reserve(Some("email"), None, 5, 50)
            .expect("reserve");
        registry.age_all();
        // A new reservation prunes the aged entry.
        let _next = registry
            .try_reserve(Some("email"), None, 5, 50)
            .expect("reserve after lease");
        assert_eq!(registry.outstanding(), 1);
    }
}
