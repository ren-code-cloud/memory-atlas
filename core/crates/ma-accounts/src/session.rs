//! Session storage primitives for the trusted authentication authority.
//!
//! This module owns the durable `user_sessions` mechanics: screened
//! issuance, sliding resolution, conditional rotation, termination, owned
//! revocation and bounded maintenance. Every protected mutation runs in one
//! immediate SQLite transaction together with its mandatory audit event.
//!
//! It does not construct trusted principals or request context, does not
//! generate session secrets and never stores plaintext credentials. Those
//! belong to `ma-identity`. The only credential material here is the caller's
//! SHA-256 token digest, and no public row type carries it back out.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

use crate::audit::{
    insert_login_failure, insert_session_audit, session_event, LoginFailureReason,
    SessionAuditActor, LOGIN_SUCCESS_EVENT, LOGOUT_EVENT, SESSION_REFRESH_EVENT,
    SESSION_REVOKED_EVENT,
};
use crate::clock::{add_seconds, canonical_timestamp, earliest};
use crate::error::AccountsError;
use crate::ids::new_uuid7;
use crate::rate_limit::settle_success_on;
use crate::store::{now_rfc3339, AccountsStore, VerifiedPassword};

/// Absolute session lifetime in seconds (30 days).
pub const SESSION_ABSOLUTE_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Sliding idle lifetime in seconds (7 days).
pub const SESSION_IDLE_SECONDS: i64 = 7 * 24 * 60 * 60;
/// Maximum active sessions per user.
pub const MAX_ACTIVE_SESSIONS: usize = 10;

/// SHA-256 hex digest of a subject value.
pub fn subject_digest(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Validates a presented 64-hex secret and normalizes case.
pub(crate) fn normalized_presented_secret(value: &str) -> Result<String, AccountsError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AccountsError::AuthenticationFailed);
    }
    Ok(value.to_ascii_lowercase())
}

/// New session row requested by the trusted authority.
///
/// The user and credential identity come from an opaque [`VerifiedPassword`]
/// capability supplied beside this value, never from a caller-supplied user
/// identifier. Organization and team context have no representation at all,
/// so personal session issuance cannot select them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewSession {
    token_hash: String,
    auth_method: String,
    created_at: String,
    expires_at: String,
    idle_expires_at: String,
}

impl NewSession {
    /// Builds a validated session description.
    pub(crate) fn new(
        token_hash: impl Into<String>,
        auth_method: impl Into<String>,
        created_at: impl Into<String>,
        expires_at: impl Into<String>,
        idle_expires_at: impl Into<String>,
    ) -> Result<Self, AccountsError> {
        let value = Self {
            token_hash: token_hash.into(),
            auth_method: auth_method.into(),
            created_at: created_at.into(),
            expires_at: expires_at.into(),
            idle_expires_at: idle_expires_at.into(),
        };
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), AccountsError> {
        validate_token_hash(&self.token_hash)?;
        if self.auth_method.is_empty()
            || self.auth_method.len() > 64
            || self.auth_method.chars().any(char::is_control)
        {
            return Err(AccountsError::InvalidInput(
                "session auth method must be 1 to 64 printable bytes".to_owned(),
            ));
        }
        for timestamp in [&self.created_at, &self.expires_at, &self.idle_expires_at] {
            if canonical_timestamp(timestamp)? != *timestamp {
                return Err(AccountsError::InvalidInput(
                    "session timestamps must be canonical UTC".to_owned(),
                ));
            }
        }
        if self.created_at > self.idle_expires_at || self.idle_expires_at > self.expires_at {
            return Err(AccountsError::InvalidInput(
                "session timestamps must satisfy created <= idle <= expires".to_owned(),
            ));
        }
        Ok(())
    }
}

/// One stored session as ordinary, untrusted data.
///
/// It deliberately has no token digest field. It is not a trusted principal and
/// cannot be converted into one in this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub session_id: String,
    pub user_id: String,
    pub principal_id: String,
    pub user_status: String,
    pub auth_method: String,
    pub created_at: String,
    pub expires_at: String,
    pub idle_expires_at: String,
    pub last_used_at: String,
    pub revoked_at: Option<String>,
    pub active_org_id: Option<String>,
    pub active_team_id: Option<String>,
}

/// Committed result of one screened session issuance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInsertOutcome {
    pub session_id: String,
    /// Sessions revoked to stay inside the active-session cap, oldest first.
    pub evicted_session_ids: Vec<String>,
    /// Absolute expiration committed for the new session.
    pub expires_at: String,
    /// Sliding idle expiration committed for the new session.
    pub idle_expires_at: String,
}

/// Outcome of resolving and sliding one presented credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionResolution {
    /// The session is live and its idle deadline was advanced.
    Resolved(SessionRow),
    /// No session carries this digest.
    Unknown,
    /// The session was revoked.
    Revoked,
    /// The absolute or idle deadline has passed.
    Expired,
    /// The owning account is not active.
    AccountUnavailable,
    /// The stored session carries organization or team context this
    /// milestone cannot verify.
    UnsupportedContext,
    /// The row changed under the conditional update.
    ConcurrentChange,
}

/// Outcome of one atomic token rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionRotation {
    /// Exactly one contender rotated the token.
    Rotated(SessionRow),
    /// The presented credential is no longer current. Another contender won
    /// or the session is unknown. Nothing was written.
    Lost,
    /// The session was revoked.
    Revoked,
    /// The absolute or idle deadline has passed.
    Expired,
    /// The owning account is not active.
    AccountUnavailable,
    /// The stored session carries unverifiable context.
    UnsupportedContext,
}

/// Outcome of terminating the session behind one presented credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTermination {
    /// This call revoked a previously live row.
    Terminated(SessionRow),
    /// The credential is unknown or the session was already inactive.
    AlreadyInactive,
}

/// Outcome of revoking one session owned by the authenticated human.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnedRevocation {
    /// The target belongs to the authenticated human and is now revoked.
    Revoked,
    /// The target does not exist or belongs to someone else. Deliberately
    /// indistinguishable.
    NotFoundOrNotOwned,
}

/// Counts removed by one bounded maintenance pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MaintenanceOutcome {
    pub sessions_removed: usize,
    pub rate_limits_removed: usize,
}

impl AccountsStore {
    /// Inserts one session for an opaque verified credential and settles the
    /// authentication counters in the same transaction.
    ///
    /// Inside one immediate transaction it re-reads the account status and the
    /// live credential material, rejects a stale capability, applies the
    /// prepared non-downgrading password upgrade when one exists, revokes the
    /// oldest active sessions until the cap admits one more row, inserts the
    /// session, writes every mandatory audit event and settles the counters.
    /// Any failure rolls the whole login back, so a committed session cannot
    /// be orphaned by a later counter failure.
    pub(crate) fn complete_verified_login(
        &mut self,
        verified: &VerifiedPassword,
        session: &NewSession,
        max_active: usize,
        now: &str,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
    ) -> Result<SessionInsertOutcome, AccountsError> {
        if max_active == 0 {
            return Err(AccountsError::InvalidInput(
                "active session cap must be positive".to_owned(),
            ));
        }
        session.validate()?;
        let now = canonical_timestamp(now)?;
        let session_id = new_uuid7();
        let user_id = verified.user_id().to_owned();

        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let (status, principal_id): (String, String) = transaction
            .query_row(
                "SELECT status, principal_id FROM users WHERE user_id = ?1",
                params![user_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(AccountsError::AccountUnavailable)?;
        if status != "active" {
            return Err(AccountsError::AccountUnavailable);
        }
        let live_material: Option<(String, Option<String>)> = transaction
            .query_row(
                "SELECT secret_material, revoked_at FROM user_credentials \
                 WHERE credential_id = ?1 AND user_id = ?2 AND kind = 'password'",
                params![verified.credential_id(), user_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (live_material, revoked_at) = live_material.ok_or(AccountsError::CredentialChanged)?;
        if revoked_at.is_some() || !verified.material_matches(&live_material) {
            return Err(AccountsError::CredentialChanged);
        }

        // The prepared non-downgrading upgrade commits with the session and
        // counter settlement below, or not at all.
        if verified.needs_upgrade() {
            crate::store::apply_verified_password_upgrade_on(&transaction, verified)?;
        }

        let mut active: i64 = transaction.query_row(
            "SELECT count(*) FROM user_sessions \
             WHERE user_id = ?1 AND revoked_at IS NULL AND expires_at > ?2 AND idle_expires_at > ?2",
            params![user_id, now],
            |row| row.get(0),
        )?;
        let mut evicted_session_ids = Vec::new();
        while active >= max_active as i64 {
            let oldest: Option<String> = transaction
                .query_row(
                    "SELECT session_id FROM user_sessions \
                     WHERE user_id = ?1 AND revoked_at IS NULL \
                       AND expires_at > ?2 AND idle_expires_at > ?2 \
                     ORDER BY created_at, session_id LIMIT 1",
                    params![user_id, now],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(oldest) = oldest else { break };
            let updated = transaction.execute(
                "UPDATE user_sessions SET revoked_at = ?1 \
                 WHERE session_id = ?2 AND revoked_at IS NULL",
                params![now, oldest],
            )?;
            if updated == 1 {
                let audit_id = new_uuid7();
                let request_id = format!("session-cap:{}", new_uuid7());
                let event = session_event(
                    SESSION_REVOKED_EVENT,
                    &audit_id,
                    &now,
                    &request_id,
                    &oldest,
                    Some(SessionAuditActor {
                        user_id: &user_id,
                        principal_id: &principal_id,
                    }),
                    "session-cap",
                )?;
                insert_session_audit(&transaction, &event)
                    .map_err(|_| AccountsError::AuditFailure)?;
                evicted_session_ids.push(oldest);
            }
            active -= 1;
        }

        transaction.execute(
            "INSERT INTO user_sessions(\
                 session_id, user_id, token_hash, auth_method, active_org_id, active_team_id, \
                 created_at, expires_at, idle_expires_at, last_used_at, revoked_at\
             ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, ?7, ?5, NULL)",
            params![
                session_id,
                user_id,
                session.token_hash,
                session.auth_method,
                session.created_at,
                session.expires_at,
                session.idle_expires_at,
            ],
        )?;

        let audit_id = new_uuid7();
        let request_id = format!("login:{}", new_uuid7());
        let event = session_event(
            LOGIN_SUCCESS_EVENT,
            &audit_id,
            &now,
            &request_id,
            &session_id,
            Some(SessionAuditActor {
                user_id: &user_id,
                principal_id: &principal_id,
            }),
            "password-login",
        )?;
        insert_session_audit(&transaction, &event).map_err(|_| AccountsError::AuditFailure)?;
        settle_success_on(&transaction, email_subject, ip_subject)?;

        transaction.commit()?;
        Ok(SessionInsertOutcome {
            session_id,
            evicted_session_ids,
            expires_at: session.expires_at.clone(),
            idle_expires_at: session.idle_expires_at.clone(),
        })
    }

    /// Issues one session for a verified credential under the approved policy.
    ///
    /// The caller supplies the new raw secret. The digest, timestamps,
    /// expirations and active-session cap are computed here and cannot be
    /// selected by the caller.
    pub fn complete_presented_login(
        &mut self,
        verified: &VerifiedPassword,
        presented_secret: &str,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
    ) -> Result<SessionInsertOutcome, AccountsError> {
        let secret = normalized_presented_secret(presented_secret)?;
        let token_hash = subject_digest(&secret);
        let now = now_rfc3339();
        let expires_at = add_seconds(&now, SESSION_ABSOLUTE_SECONDS)?;
        let idle_expires_at =
            earliest(&add_seconds(&now, SESSION_IDLE_SECONDS)?, &expires_at).to_owned();
        let session = NewSession::new(token_hash, "password", &now, expires_at, idle_expires_at)?;
        self.complete_verified_login(
            verified,
            &session,
            MAX_ACTIVE_SESSIONS,
            &now,
            email_subject,
            ip_subject,
        )
    }

    /// Settles a failed login: arms progressive delays and records the failure
    /// audit in one transaction with the current authoritative time.
    pub fn settle_failed_login(
        &mut self,
        email_subject: Option<&str>,
        ip_subject: Option<&str>,
        request_id: &str,
        email_threshold: u32,
        ip_threshold: u32,
    ) -> Result<(), AccountsError> {
        let now = now_rfc3339();
        let audit_id = new_uuid7();
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (bucket, subject, threshold) in [
            ("login_email", email_subject, email_threshold),
            ("login_ip", ip_subject, ip_threshold),
        ] {
            if let Some(subject) = subject {
                crate::rate_limit::arm_confirmed_failure(
                    &transaction,
                    bucket,
                    subject,
                    &now,
                    threshold,
                    crate::rate_limit::AUTHENTICATION_WINDOW_SECONDS,
                )?;
            }
        }
        insert_login_failure(
            &transaction,
            request_id,
            LoginFailureReason::InvalidCredentials,
            &now,
            &audit_id,
        )
        .map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;
        Ok(())
    }

    /// Test-only lower-level issuance without counter settlement.
    #[cfg(test)]
    pub(crate) fn insert_verified_session(
        &mut self,
        verified: &VerifiedPassword,
        session: &NewSession,
        max_active: usize,
        now: &str,
    ) -> Result<SessionInsertOutcome, AccountsError> {
        self.complete_verified_login(verified, session, max_active, now, None, None)
    }

    /// Resolves a presented secret with authoritative policy.
    pub fn resolve_presented_session(
        &mut self,
        presented: &str,
    ) -> Result<SessionResolution, AccountsError> {
        let digest = subject_digest(&normalized_presented_secret(presented)?);
        self.resolve_session(&digest, &now_rfc3339(), SESSION_IDLE_SECONDS)
    }

    /// Rotates a presented secret to a new presented secret.
    pub fn rotate_presented_session(
        &mut self,
        presented: &str,
        new_presented: &str,
    ) -> Result<SessionRotation, AccountsError> {
        let digest = subject_digest(&normalized_presented_secret(presented)?);
        let new_digest = subject_digest(&normalized_presented_secret(new_presented)?);
        self.rotate_session(&digest, &new_digest, &now_rfc3339(), SESSION_IDLE_SECONDS)
    }

    /// Terminates the presented session.
    pub fn terminate_presented_session(
        &mut self,
        presented: &str,
    ) -> Result<SessionTermination, AccountsError> {
        let digest = subject_digest(&normalized_presented_secret(presented)?);
        self.terminate_session(&digest, &now_rfc3339(), "self-logout")
    }

    /// Revokes one target session owned by the presented session's user.
    pub fn revoke_owned_presented_session(
        &mut self,
        presented: &str,
        target_session_id: &str,
    ) -> Result<OwnedRevocation, AccountsError> {
        let digest = subject_digest(&normalized_presented_secret(presented)?);
        self.revoke_owned_session(
            &digest,
            target_session_id,
            &now_rfc3339(),
            SESSION_IDLE_SECONDS,
        )
    }

    /// Lists the presented user's sessions.
    pub fn list_presented_sessions(
        &mut self,
        presented: &str,
    ) -> Result<Vec<SessionRow>, AccountsError> {
        let digest = subject_digest(&normalized_presented_secret(presented)?);
        self.list_sessions_for_authenticated(&digest, &now_rfc3339())
    }

    /// Revokes every other session of the presented user.
    pub fn revoke_all_other_presented_sessions(
        &mut self,
        presented: &str,
    ) -> Result<usize, AccountsError> {
        let digest = subject_digest(&normalized_presented_secret(presented)?);
        self.revoke_all_user_sessions(&digest, &now_rfc3339(), true)
    }

    /// Bounded maintenance with authoritative policy values.
    pub fn maintain_sessions(&mut self, limit: usize) -> Result<MaintenanceOutcome, AccountsError> {
        self.maintain_expired_state(
            &now_rfc3339(),
            SESSION_ABSOLUTE_SECONDS,
            crate::rate_limit::AUTHENTICATION_WINDOW_SECONDS,
            limit,
        )
    }
    /// Resolves the session behind one digest and advances its sliding idle
    /// deadline, capped at the absolute expiry.
    #[allow(clippy::result_large_err)] // The outcome enum intentionally carries the full session row.
    pub(crate) fn resolve_session(
        &mut self,
        token_hash: &str,
        now: &str,
        idle_lifetime_seconds: i64,
    ) -> Result<SessionResolution, AccountsError> {
        validate_token_hash(token_hash)?;
        if idle_lifetime_seconds <= 0 {
            return Err(AccountsError::InvalidInput(
                "idle lifetime must be positive".to_owned(),
            ));
        }
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut row) = load_session(&transaction, token_hash)? else {
            return Ok(SessionResolution::Unknown);
        };
        if let Err(outcome) = evaluate(&row, &now) {
            return Ok(outcome);
        }
        let effective_now = monotonic_session_now(&row, &now);
        if let Err(outcome) = evaluate(&row, &effective_now) {
            return Ok(outcome);
        }
        let idle_deadline = add_seconds(&effective_now, idle_lifetime_seconds)?;
        let idle_expires_at = earliest(&idle_deadline, &row.expires_at).to_owned();
        let updated = transaction.execute(
            "UPDATE user_sessions SET last_used_at = ?1, idle_expires_at = ?2 \
             WHERE session_id = ?3 AND token_hash = ?4 AND revoked_at IS NULL",
            params![effective_now, idle_expires_at, row.session_id, token_hash],
        )?;
        if updated != 1 {
            return Ok(SessionResolution::ConcurrentChange);
        }
        transaction.commit()?;
        row.last_used_at = effective_now;
        row.idle_expires_at = idle_expires_at;
        Ok(SessionResolution::Resolved(row))
    }

    /// Atomically rotates the digest of one presented session credential.
    ///
    /// The conditional replacement is the only write. A contender that loses
    /// the race writes nothing: it cannot revoke the winner, restore the old
    /// digest, mint another credential or move the absolute expiry.
    pub(crate) fn rotate_session(
        &mut self,
        presented_hash: &str,
        new_hash: &str,
        now: &str,
        idle_lifetime_seconds: i64,
    ) -> Result<SessionRotation, AccountsError> {
        validate_token_hash(presented_hash)?;
        validate_token_hash(new_hash)?;
        if presented_hash == new_hash {
            return Err(AccountsError::InvalidInput(
                "rotated token digest must differ".to_owned(),
            ));
        }
        if idle_lifetime_seconds <= 0 {
            return Err(AccountsError::InvalidInput(
                "idle lifetime must be positive".to_owned(),
            ));
        }
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut row) = load_session(&transaction, presented_hash)? else {
            return Ok(SessionRotation::Lost);
        };
        if let Err(outcome) = evaluate(&row, &now) {
            return Ok(match outcome {
                SessionResolution::Revoked => SessionRotation::Revoked,
                SessionResolution::Expired => SessionRotation::Expired,
                SessionResolution::AccountUnavailable => SessionRotation::AccountUnavailable,
                SessionResolution::UnsupportedContext => SessionRotation::UnsupportedContext,
                _ => SessionRotation::Lost,
            });
        }
        let effective_now = monotonic_session_now(&row, &now);
        if let Err(outcome) = evaluate(&row, &effective_now) {
            return Ok(match outcome {
                SessionResolution::Revoked => SessionRotation::Revoked,
                SessionResolution::Expired => SessionRotation::Expired,
                SessionResolution::AccountUnavailable => SessionRotation::AccountUnavailable,
                SessionResolution::UnsupportedContext => SessionRotation::UnsupportedContext,
                _ => SessionRotation::Lost,
            });
        }
        let idle_deadline = add_seconds(&effective_now, idle_lifetime_seconds)?;
        let idle_expires_at = earliest(&idle_deadline, &row.expires_at).to_owned();
        let updated = transaction.execute(
            "UPDATE user_sessions SET token_hash = ?1, last_used_at = ?2, idle_expires_at = ?3 \
             WHERE session_id = ?4 AND token_hash = ?5 AND revoked_at IS NULL",
            params![
                new_hash,
                effective_now,
                idle_expires_at,
                row.session_id,
                presented_hash
            ],
        )?;
        if updated != 1 {
            return Ok(SessionRotation::Lost);
        }
        let audit_id = new_uuid7();
        let request_id = format!("refresh:{}", new_uuid7());
        let event = session_event(
            SESSION_REFRESH_EVENT,
            &audit_id,
            &effective_now,
            &request_id,
            &row.session_id,
            Some(SessionAuditActor {
                user_id: &row.user_id,
                principal_id: &row.principal_id,
            }),
            "token-rotation",
        )?;
        insert_session_audit(&transaction, &event).map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;
        row.last_used_at = effective_now;
        row.idle_expires_at = idle_expires_at;
        Ok(SessionRotation::Rotated(row))
    }

    /// Revokes the session behind one presented credential.
    ///
    /// Idempotent: an unknown or already inactive credential is reported as
    /// [`SessionTermination::AlreadyInactive`] without leaking which.
    pub(crate) fn terminate_session(
        &mut self,
        token_hash: &str,
        now: &str,
        reason: &str,
    ) -> Result<SessionTermination, AccountsError> {
        validate_token_hash(token_hash)?;
        validate_reason(reason)?;
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut row) = load_session(&transaction, token_hash)? else {
            return Ok(SessionTermination::AlreadyInactive);
        };
        if row.revoked_at.is_some() {
            return Ok(SessionTermination::AlreadyInactive);
        }
        let updated = transaction.execute(
            "UPDATE user_sessions SET revoked_at = ?1 \
             WHERE session_id = ?2 AND revoked_at IS NULL",
            params![now, row.session_id],
        )?;
        if updated != 1 {
            return Ok(SessionTermination::AlreadyInactive);
        }
        let audit_id = new_uuid7();
        let request_id = format!("logout:{}", new_uuid7());
        let event = session_event(
            LOGOUT_EVENT,
            &audit_id,
            &now,
            &request_id,
            &row.session_id,
            Some(SessionAuditActor {
                user_id: &row.user_id,
                principal_id: &row.principal_id,
            }),
            reason,
        )?;
        insert_session_audit(&transaction, &event).map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;
        row.revoked_at = Some(now);
        Ok(SessionTermination::Terminated(row))
    }

    /// Revokes one session owned by the authenticated human.
    ///
    /// Ownership is read from the live rows inside the transaction. The target
    /// is never resolved from a caller-supplied user identifier.
    pub(crate) fn revoke_owned_session(
        &mut self,
        current_hash: &str,
        target_session_id: &str,
        now: &str,
        idle_lifetime_seconds: i64,
    ) -> Result<OwnedRevocation, AccountsError> {
        validate_token_hash(current_hash)?;
        validate_identifier("target session id", target_session_id)?;
        if idle_lifetime_seconds <= 0 {
            return Err(AccountsError::InvalidInput(
                "idle lifetime must be positive".to_owned(),
            ));
        }
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(current) = live_session(&transaction, current_hash, &now)? else {
            return Err(AccountsError::SessionUnavailable);
        };
        let target: Option<SessionRow> = transaction
            .query_row(
                &format!("{SESSION_SELECT} WHERE s.session_id = ?1"),
                params![target_session_id],
                session_from_row,
            )
            .optional()?;
        let Some(target) = target else {
            return Ok(OwnedRevocation::NotFoundOrNotOwned);
        };
        if target.user_id != current.user_id {
            // Never reveal that the target exists for another account.
            return Ok(OwnedRevocation::NotFoundOrNotOwned);
        }
        if target.revoked_at.is_none() {
            transaction.execute(
                "UPDATE user_sessions SET revoked_at = ?1 \
                 WHERE session_id = ?2 AND revoked_at IS NULL",
                params![now, target.session_id],
            )?;
            let audit_id = new_uuid7();
            let request_id = format!("revoke:{}", new_uuid7());
            let event = session_event(
                SESSION_REVOKED_EVENT,
                &audit_id,
                &now,
                &request_id,
                &target.session_id,
                Some(SessionAuditActor {
                    user_id: &current.user_id,
                    principal_id: &current.principal_id,
                }),
                "user-revocation",
            )?;
            insert_session_audit(&transaction, &event).map_err(|_| AccountsError::AuditFailure)?;
        }
        transaction.commit()?;
        Ok(OwnedRevocation::Revoked)
    }

    /// Lists the authenticated human's active sessions without secrets or
    /// token digests.
    pub(crate) fn list_sessions_for_authenticated(
        &mut self,
        current_hash: &str,
        now: &str,
    ) -> Result<Vec<SessionRow>, AccountsError> {
        validate_token_hash(current_hash)?;
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(current) = live_session(&transaction, current_hash, &now)? else {
            return Err(AccountsError::SessionUnavailable);
        };
        let mut statement = transaction.prepare(&format!(
            "{SESSION_SELECT} WHERE s.user_id = ?1 \
             AND s.revoked_at IS NULL AND s.expires_at > ?2 AND s.idle_expires_at > ?2 \
             ORDER BY s.created_at, s.session_id"
        ))?;
        let rows = statement.query_map(params![current.user_id, now], session_from_row)?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row?);
        }
        drop(statement);
        transaction.commit()?;
        Ok(sessions)
    }

    /// Revokes every session of the authenticated human, optionally keeping
    /// the current one. Internal support for future password workflows.
    ///
    /// Returns the number of revoked sessions. Every revocation is audited in
    /// the same transaction.
    pub(crate) fn revoke_all_user_sessions(
        &mut self,
        current_hash: &str,
        now: &str,
        keep_current: bool,
    ) -> Result<usize, AccountsError> {
        validate_token_hash(current_hash)?;
        let now = canonical_timestamp(now)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(current) = live_session(&transaction, current_hash, &now)? else {
            return Err(AccountsError::SessionUnavailable);
        };
        let excluded: &str = if keep_current {
            &current.session_id
        } else {
            ""
        };
        let mut statement = transaction.prepare(
            "SELECT session_id FROM user_sessions \
             WHERE user_id = ?1 AND revoked_at IS NULL AND session_id <> ?2 \
             ORDER BY created_at, session_id",
        )?;
        let targets: Vec<String> = statement
            .query_map(params![current.user_id, excluded], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        drop(statement);
        let mut revoked = 0usize;
        for target in targets {
            let updated = transaction.execute(
                "UPDATE user_sessions SET revoked_at = ?1 \
                 WHERE session_id = ?2 AND revoked_at IS NULL",
                params![now, target],
            )?;
            if updated == 1 {
                let audit_id = new_uuid7();
                let request_id = format!("revoke-all:{}", new_uuid7());
                let event = session_event(
                    SESSION_REVOKED_EVENT,
                    &audit_id,
                    &now,
                    &request_id,
                    &target,
                    Some(SessionAuditActor {
                        user_id: &current.user_id,
                        principal_id: &current.principal_id,
                    }),
                    "bulk-revocation",
                )?;
                insert_session_audit(&transaction, &event)
                    .map_err(|_| AccountsError::AuditFailure)?;
                revoked += 1;
            }
        }
        transaction.commit()?;
        Ok(revoked)
    }

    /// Removes long-expired sessions and stale rate-limit counters in bounded
    /// batches.
    ///
    /// At most `limit` rows are removed from each table per call. Session rows
    /// are retained until `session_retention_seconds` past their last
    /// meaningful timestamp so history is not discarded eagerly.
    pub(crate) fn maintain_expired_state(
        &mut self,
        now: &str,
        session_retention_seconds: i64,
        rate_limit_retention_seconds: i64,
        limit: usize,
    ) -> Result<MaintenanceOutcome, AccountsError> {
        if limit == 0 {
            return Err(AccountsError::InvalidInput(
                "maintenance limit must be positive".to_owned(),
            ));
        }
        if session_retention_seconds <= 0 || rate_limit_retention_seconds <= 0 {
            return Err(AccountsError::InvalidInput(
                "maintenance retention must be positive".to_owned(),
            ));
        }
        let now = canonical_timestamp(now)?;
        let session_cutoff = add_seconds(&now, -session_retention_seconds)?;
        let rate_limit_cutoff = add_seconds(&now, -rate_limit_retention_seconds)?;
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sessions_removed = transaction.execute(
            "DELETE FROM user_sessions WHERE session_id IN (\
                 SELECT session_id FROM user_sessions \
                 WHERE (revoked_at IS NOT NULL AND revoked_at < ?1) \
                    OR (revoked_at IS NULL AND expires_at < ?1) \
                 ORDER BY session_id LIMIT ?2)",
            params![session_cutoff, limit as i64],
        )?;
        let rate_limits_removed = transaction.execute(
            "DELETE FROM auth_rate_limits WHERE rowid IN (\
                 SELECT rowid FROM auth_rate_limits \
                 WHERE updated_at < ?1 ORDER BY updated_at, rowid LIMIT ?2)",
            params![rate_limit_cutoff, limit as i64],
        )?;
        transaction.commit()?;
        Ok(MaintenanceOutcome {
            sessions_removed,
            rate_limits_removed,
        })
    }

    /// Records one authentication failure without attributing it to an
    /// account owner.
    pub fn record_login_failure(
        &mut self,
        request_id: &str,
        reason: LoginFailureReason,
        now: &str,
    ) -> Result<(), AccountsError> {
        validate_identifier("request id", request_id)?;
        let now = canonical_timestamp(now)?;
        let audit_id = new_uuid7();
        insert_login_failure(self.connection(), request_id, reason, &now, &audit_id)
            .map_err(|_| AccountsError::AuditFailure)
    }
}

const SESSION_SELECT: &str = "SELECT s.session_id, s.user_id, u.principal_id, u.status, \
     s.auth_method, s.created_at, s.expires_at, s.idle_expires_at, s.last_used_at, \
     s.revoked_at, s.active_org_id, s.active_team_id \
     FROM user_sessions s JOIN users u ON u.user_id = s.user_id";

fn session_from_row(row: &rusqlite::Row<'_>) -> Result<SessionRow, rusqlite::Error> {
    Ok(SessionRow {
        session_id: row.get(0)?,
        user_id: row.get(1)?,
        principal_id: row.get(2)?,
        user_status: row.get(3)?,
        auth_method: row.get(4)?,
        created_at: row.get(5)?,
        expires_at: row.get(6)?,
        idle_expires_at: row.get(7)?,
        last_used_at: row.get(8)?,
        revoked_at: row.get(9)?,
        active_org_id: row.get(10)?,
        active_team_id: row.get(11)?,
    })
}

fn load_session(
    connection: &Connection,
    token_hash: &str,
) -> Result<Option<SessionRow>, AccountsError> {
    Ok(connection
        .query_row(
            &format!("{SESSION_SELECT} WHERE s.token_hash = ?1"),
            params![token_hash],
            session_from_row,
        )
        .optional()?)
}

/// Loads a presented session that is currently live, or nothing.
pub(crate) fn live_session(
    connection: &Connection,
    token_hash: &str,
    now: &str,
) -> Result<Option<SessionRow>, AccountsError> {
    let Some(row) = load_session(connection, token_hash)? else {
        return Ok(None);
    };
    if evaluate(&row, now).is_err() {
        return Ok(None);
    }
    Ok(Some(row))
}

/// Clamps an update instant to be monotonic with respect to `created_at` and
/// `last_used_at` so a small backward wall-clock step never violates
/// `CHECK(last_used_at >= created_at AND last_used_at <= idle_expires_at)`.
fn monotonic_session_now(row: &SessionRow, now: &str) -> String {
    now.max(row.created_at.as_str())
        .max(row.last_used_at.as_str())
        .to_owned()
}

/// Classifies one stored session against the current instant.
#[allow(clippy::result_large_err)] // Shares the public outcome enum; the row is the useful payload.
fn evaluate(row: &SessionRow, now: &str) -> Result<(), SessionResolution> {
    if row.revoked_at.is_some() {
        return Err(SessionResolution::Revoked);
    }
    if now >= row.expires_at.as_str() || now >= row.idle_expires_at.as_str() {
        return Err(SessionResolution::Expired);
    }
    if row.active_org_id.is_some() || row.active_team_id.is_some() {
        return Err(SessionResolution::UnsupportedContext);
    }
    if row.user_status != "active" {
        return Err(SessionResolution::AccountUnavailable);
    }
    Ok(())
}

fn validate_token_hash(token_hash: &str) -> Result<(), AccountsError> {
    if token_hash.len() != 64
        || !token_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(AccountsError::InvalidInput(
            "token digest must be 64 lowercase hex characters".to_owned(),
        ));
    }
    Ok(())
}

fn validate_identifier(name: &str, value: &str) -> Result<(), AccountsError> {
    if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        return Err(AccountsError::InvalidInput(format!(
            "{name} must be 1 to 128 printable bytes"
        )));
    }
    Ok(())
}

fn validate_reason(reason: &str) -> Result<(), AccountsError> {
    if reason.is_empty() || reason.len() > 64 || reason.chars().any(char::is_control) {
        return Err(AccountsError::InvalidInput(
            "session reason must be 1 to 64 printable bytes".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::PasswordPolicy;
    use crate::store::NewBootstrapAccount;
    use crate::test_support::TestRoot;

    const PASS: &str = "correct horse battery staple";
    const BASE: &str = "2026-01-01T00:00:00Z";
    const IDLE: i64 = 7 * 24 * 60 * 60;
    const ABSOLUTE: i64 = 30 * 24 * 60 * 60;

    fn shift(base: &str, seconds: i64) -> String {
        add_seconds(base, seconds).expect("shift")
    }

    fn digest(seed: &str) -> String {
        subject(seed)
    }

    fn subject(seed: &str) -> String {
        // Distinct deterministic 64-hex digests for fixture rows.
        let mut value = String::new();
        let mut counter = 0u32;
        while value.len() < 64 {
            let byte = seed
                .bytes()
                .cycle()
                .nth(counter as usize)
                .unwrap_or(b'0')
                .wrapping_add(counter as u8);
            value.push_str(&format!("{byte:02x}"));
            counter += 1;
        }
        value.truncate(64);
        value
    }

    fn seeded() -> (TestRoot, AccountsStore, VerifiedPassword) {
        let root = TestRoot::create("session-storage");
        let mut store = AccountsStore::initialize(root.path()).expect("initialize");
        let credential = PasswordPolicy::approved().hash(PASS).expect("hash");
        store
            .bootstrap_first_account(&NewBootstrapAccount::new(
                crate::email::EmailIdentifier::parse("ada@example.test").expect("email"),
                "Ada Lovelace",
                None,
                credential,
            ))
            .expect("bootstrap");
        let user = store
            .find_user_by_normalized_email(
                &crate::email::EmailIdentifier::parse("ada@example.test").expect("email"),
            )
            .expect("lookup")
            .expect("user");
        let record = store
            .active_password_credential(&user.user_id)
            .expect("read")
            .expect("credential");
        let verified = record
            .verify_and_prepare_upgrade(PASS, &PasswordPolicy::approved())
            .expect("verify")
            .expect("verified");
        (root, store, verified)
    }

    fn insert(
        store: &mut AccountsStore,
        verified: &VerifiedPassword,
        now: &str,
        seed: &str,
    ) -> String {
        let session = NewSession::new(
            digest(seed),
            "password",
            now,
            shift(now, ABSOLUTE),
            shift(now, IDLE),
        )
        .expect("session");
        store
            .insert_verified_session(verified, &session, 10, now)
            .expect("insert")
            .session_id
    }

    #[test]
    fn sliding_idle_expiry_never_exceeds_absolute() {
        let (_root, mut store, verified) = seeded();
        let _ = insert(&mut store, &verified, BASE, "one");
        let token = digest("one");
        // Touch inside each idle window so the session stays live.
        for day in [1i64, 7, 13, 19] {
            assert!(matches!(
                store
                    .resolve_session(&token, &shift(BASE, day * 24 * 60 * 60), IDLE)
                    .expect("resolve"),
                SessionResolution::Resolved(_)
            ));
        }
        let outcome = store
            .resolve_session(&token, &shift(BASE, 25 * 24 * 60 * 60), IDLE)
            .expect("resolve");
        match outcome {
            SessionResolution::Resolved(row) => {
                assert_eq!(row.idle_expires_at, row.expires_at);
            }
            other => panic!("expected resolution, got {other:?}"),
        }
    }

    #[test]
    fn idle_expiration_rejects_and_absolute_expiration_rejects() {
        let (_root, mut store, verified) = seeded();
        let _ = insert(&mut store, &verified, BASE, "expiry");
        let token = digest("expiry");
        assert_eq!(
            store
                .resolve_session(&token, &shift(BASE, IDLE + 1), IDLE)
                .expect("resolve"),
            SessionResolution::Expired
        );
        assert_eq!(
            store
                .resolve_session(&token, &shift(BASE, ABSOLUTE + 1), IDLE)
                .expect("resolve"),
            SessionResolution::Expired
        );
    }

    #[test]
    fn rotation_preserves_absolute_expiry_and_rejects_the_old_token() {
        let (_root, mut store, verified) = seeded();
        let _ = insert(&mut store, &verified, BASE, "rotate");
        let now = shift(BASE, 60);
        let new_hash = digest("rotated");
        let rotation = store
            .rotate_session(&digest("rotate"), &new_hash, &now, IDLE)
            .expect("rotate");
        let row = match rotation {
            SessionRotation::Rotated(row) => row,
            other => panic!("expected rotation, got {other:?}"),
        };
        assert_eq!(row.expires_at, shift(BASE, ABSOLUTE));
        assert_eq!(
            store
                .rotate_session(&digest("rotate"), &digest("again"), &now, IDLE)
                .expect("loser"),
            SessionRotation::Lost
        );
        assert!(matches!(
            store
                .resolve_session(&new_hash, &now, IDLE)
                .expect("resolve"),
            SessionResolution::Resolved(_)
        ));
    }

    #[test]
    fn revoked_and_expired_sessions_do_not_consume_capacity() {
        let (_root, mut store, verified) = seeded();
        for index in 0..5 {
            insert(&mut store, &verified, BASE, &format!("cap-{index}"));
        }
        for index in 0..5 {
            let outcome = store
                .terminate_session(&digest(&format!("cap-{index}")), BASE, "test")
                .expect("terminate");
            assert!(matches!(outcome, SessionTermination::Terminated(_)));
        }
        for index in 0..10 {
            insert(&mut store, &verified, BASE, &format!("after-{index}"));
        }
        let listed = store
            .list_sessions_for_authenticated(&digest("after-0"), BASE)
            .expect("list");
        assert_eq!(listed.len(), 10);
    }

    #[test]
    fn unsupported_active_context_fails_closed() {
        let (root, mut store, verified) = seeded();
        let _ = insert(&mut store, &verified, BASE, "context");
        let connection = Connection::open(root.path().join(crate::schema::ACCOUNTS_DB_FILENAME))
            .expect("raw connection");
        connection
            .execute_batch(&format!(
                "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) \
                 SELECT 'org-1', 'Org', 'org', 'active', 'member_all', user_id, '{BASE}', '{BASE}' FROM users; \
                 UPDATE user_sessions SET active_org_id = 'org-1';"
            ))
            .expect("stage context");
        assert_eq!(
            store
                .resolve_session(&digest("context"), BASE, IDLE)
                .expect("resolve"),
            SessionResolution::UnsupportedContext
        );
    }

    #[test]
    fn mandatory_audit_failure_rolls_back_session_insertion() {
        let (_root, mut store, verified) = seeded();
        store
            .connection_for_test()
            .execute_batch(
                "CREATE TRIGGER forced_audit_failure BEFORE INSERT ON accounts_audit_events \
                 BEGIN SELECT RAISE(ABORT, 'forced audit failure'); END;",
            )
            .expect("trigger");
        let session = NewSession::new(
            digest("audit"),
            "password",
            BASE,
            shift(BASE, ABSOLUTE),
            shift(BASE, IDLE),
        )
        .expect("session");
        let error = store
            .insert_verified_session(&verified, &session, 10, BASE)
            .expect_err("audit failure must fail the mutation");
        assert!(matches!(error, AccountsError::AuditFailure));
        let sessions: i64 = store
            .connection_for_test()
            .query_row("SELECT count(*) FROM user_sessions", [], |row| row.get(0))
            .expect("count");
        assert_eq!(sessions, 0);
    }
    const REPLACEMENT_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g";

    #[test]
    fn stale_verification_cannot_issue_a_session() {
        let (_root, mut store, verified) = seeded();
        store
            .connection_for_test()
            .execute(
                "UPDATE user_credentials SET secret_material = ?1",
                params![REPLACEMENT_PHC],
            )
            .expect("replace credential");
        let session = NewSession::new(
            digest("stale"),
            "password",
            BASE,
            shift(BASE, ABSOLUTE),
            shift(BASE, IDLE),
        )
        .expect("session");
        let error = store
            .complete_verified_login(&verified, &session, 10, BASE, None, None)
            .expect_err("stale verification must fail");
        assert!(matches!(error, AccountsError::CredentialChanged));
        let sessions: i64 = store
            .connection_for_test()
            .query_row("SELECT count(*) FROM user_sessions", [], |row| row.get(0))
            .expect("count");
        assert_eq!(sessions, 0);
    }

    #[test]
    fn disabled_account_invalidates_existing_sessions() {
        let (_root, mut store, verified) = seeded();
        let _ = insert(&mut store, &verified, BASE, "disable");
        store
            .connection_for_test()
            .execute("UPDATE users SET status = 'disabled'", [])
            .expect("disable");
        assert_eq!(
            store
                .resolve_session(&digest("disable"), BASE, IDLE)
                .expect("resolve"),
            SessionResolution::AccountUnavailable
        );
    }

    #[test]
    fn session_ownership_is_isolated_between_users() {
        let (_root, mut store, verified) = seeded();
        let second_user = crate::store::NewUser {
            user_id: "user-2".to_owned(),
            principal_id: "human:user-2".to_owned(),
            email: "second@example.test".to_owned(),
            full_name: "Second User".to_owned(),
            display_name: None,
            status: "active".to_owned(),
            created_at: BASE.to_owned(),
            updated_at: BASE.to_owned(),
        };
        let audit = crate::audit::AuditContext {
            audit_id: "audit-second".to_owned(),
            occurred_at: BASE.to_owned(),
            request_id: "request-second".to_owned(),
            actor_user_id: Some("user-2".to_owned()),
            actor_principal_id: None,
            org_id: None,
            team_id: None,
            details: crate::audit::AuditDetails::empty(),
        };
        store
            .create_user_with_audit(&second_user, &audit)
            .expect("second user");
        let second_credential = PasswordPolicy::approved().hash(PASS).expect("hash");
        store
            .connection_for_test()
            .execute(
                "INSERT INTO user_credentials(credential_id, user_id, kind, provider, subject, secret_material, created_at, revoked_at) \
                 VALUES ('cred-second', 'user-2', 'password', NULL, NULL, ?1, ?2, NULL)",
                params![second_credential.as_stored(), BASE],
            )
            .expect("second credential");
        let second_record = store
            .active_password_credential("user-2")
            .expect("read")
            .expect("record");
        let second_verified = second_record
            .verify_and_prepare_upgrade(PASS, &PasswordPolicy::approved())
            .expect("verify")
            .expect("verified");

        let first_session = insert(&mut store, &verified, BASE, "first");
        let second_session = insert(&mut store, &second_verified, BASE, "second");

        let listed = store
            .list_sessions_for_authenticated(&digest("second"), BASE)
            .expect("list second");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].session_id, second_session);
        assert_eq!(
            store
                .revoke_owned_session(&digest("second"), &first_session, BASE, IDLE)
                .expect("revoke attempt"),
            OwnedRevocation::NotFoundOrNotOwned
        );
        assert!(matches!(
            store
                .resolve_session(&digest("first"), BASE, IDLE)
                .expect("resolve first"),
            SessionResolution::Resolved(_)
        ));
    }

    #[test]
    fn backward_wall_clock_step_preserves_monotonicity_and_expiry() {
        let (_root, mut store, verified) = seeded();
        let _ = insert(&mut store, &verified, BASE, "clock");
        let token = digest("clock");

        // A 1-second backward wall-clock step before created_at must not fail
        // SQLite's CHECK(last_used_at >= created_at AND last_used_at <= idle_expires_at).
        let before_created = shift(BASE, -1);
        let resolved = store
            .resolve_session(&token, &before_created, IDLE)
            .expect("backward step before created_at resolves");
        match resolved {
            SessionResolution::Resolved(row) => {
                assert_eq!(row.last_used_at, BASE);
                assert_eq!(row.idle_expires_at, shift(BASE, IDLE));
            }
            other => panic!("expected resolution, got {other:?}"),
        }

        // Advance last_used_at, then step the clock back by 1 second.
        let forward = shift(BASE, 10);
        assert!(matches!(
            store
                .resolve_session(&token, &forward, IDLE)
                .expect("advance last_used_at"),
            SessionResolution::Resolved(_)
        ));
        let behind_last_used = shift(BASE, 9);
        match store
            .resolve_session(&token, &behind_last_used, IDLE)
            .expect("backward step before last_used_at resolves")
        {
            SessionResolution::Resolved(row) => {
                assert_eq!(row.last_used_at, forward);
                assert_eq!(row.idle_expires_at, shift(&forward, IDLE));
            }
            other => panic!("expected resolution, got {other:?}"),
        }

        // Rotation under a 1-second backward step also stays monotonic.
        let rotated_token = digest("clock-rotated");
        match store
            .rotate_session(&token, &rotated_token, &behind_last_used, IDLE)
            .expect("backward step rotation succeeds")
        {
            SessionRotation::Rotated(row) => {
                assert_eq!(row.last_used_at, forward);
                assert_eq!(row.idle_expires_at, shift(&forward, IDLE));
            }
            other => panic!("expected rotation, got {other:?}"),
        }

        // Immediate rotation of a brand-new session with a 1-second backward step
        // before created_at also succeeds without violating SQLite CHECK constraints.
        let _ = insert(&mut store, &verified, BASE, "clock-fresh");
        match store
            .rotate_session(
                &digest("clock-fresh"),
                &digest("clock-fresh-next"),
                &before_created,
                IDLE,
            )
            .expect("backward step rotation before created_at succeeds")
        {
            SessionRotation::Rotated(row) => {
                assert_eq!(row.last_used_at, BASE);
                assert_eq!(row.idle_expires_at, shift(BASE, IDLE));
            }
            other => panic!("expected rotation, got {other:?}"),
        }

        // Expiration checks still fail closed strictly against idle_expires_at and expires_at.
        assert_eq!(
            store
                .resolve_session(&rotated_token, &shift(&forward, IDLE), IDLE)
                .expect("idle expiry"),
            SessionResolution::Expired
        );
        assert_eq!(
            store
                .rotate_session(
                    &rotated_token,
                    &digest("clock-after-expiry"),
                    &shift(BASE, ABSOLUTE),
                    IDLE,
                )
                .expect("absolute expiry"),
            SessionRotation::Expired
        );

        // Even with a backward clock before created_at, an already-expired session
        // (expires_at == created_at) still fails closed.
        let expired_id = insert(&mut store, &verified, BASE, "clock-already-expired");
        store
            .connection_for_test()
            .execute(
                "UPDATE user_sessions SET expires_at = created_at, idle_expires_at = created_at, last_used_at = created_at WHERE session_id = ?1",
                params![expired_id],
            )
            .expect("expire session at creation");
        assert_eq!(
            store
                .resolve_session(&digest("clock-already-expired"), &before_created, IDLE)
                .expect("expired session fails closed"),
            SessionResolution::Expired
        );
    }
}
