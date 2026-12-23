//! Trusted session authority and request-context resolution.
//!
//! Composes the accounts session primitives with trusted principal
//! construction. This is the only place that turns a live session into a
//! [`RequestContext`].
//!
//! - Session secrets are generated here, never in the storage crate.
//! - Only SHA-256 digests cross into storage.
//! - The context comes from the stored principal of a validated session,
//!   never from a caller-supplied user id.
//! - A resolved session is authentication evidence, not an approval.
//! - Every operation runs as one bounded worker job. Async variants await a
//!   completion channel and never block a runtime thread.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use ma_accounts::{
    now_timestamp, AccountsError, EmailIdentifier, MaintenanceOutcome, OwnedRevocation,
    SessionResolution, SessionRotation, SessionRow, SessionTermination,
};
use ma_domain::PrincipalId;
use sha2::{Digest, Sha256};

use crate::error::IdentityError;
use crate::password::{lock_authority, validate_audience_value, AuthorityState, PasswordAuthority};
use crate::principal::{HumanPrincipal, Principal, RequestContext};

/// Approved session policy values are defined once in the accounts boundary.
pub use ma_accounts::{MAX_ACTIVE_SESSIONS, SESSION_ABSOLUTE_SECONDS, SESSION_IDLE_SECONDS};

/// Session secret length in bytes.
pub const SESSION_SECRET_BYTES: usize = 32;
/// Login failures allowed per normalized email per window.
pub const LOGIN_EMAIL_LIMIT: u32 = 5;
/// Login failures allowed per client address per window.
pub const LOGIN_IP_LIMIT: u32 = 50;

const MAX_SESSION_IDENTIFIER_BYTES: usize = 128;

pub use ma_accounts::{progressive_delay_seconds, MAX_PROGRESSIVE_DELAY_SECONDS};

/// An opaque session secret.
///
/// Private value, redacted `Debug`. Only [`SessionSecret::expose_secret`]
/// returns it.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionSecret(String);

impl SessionSecret {
    fn generate() -> Result<Self, IdentityError> {
        let mut bytes = [0u8; SESSION_SECRET_BYTES];
        getrandom::fill(&mut bytes).map_err(|_| IdentityError::PasswordSubsystemUnavailable)?;
        Ok(Self(hex(&bytes)))
    }

    /// Validates a presented secret and normalizes hex case.
    pub fn from_presented(value: &str) -> Result<Self, IdentityError> {
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(IdentityError::InvalidCredentials);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    /// The raw secret. Handle it as a credential.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// SHA-256 digest stored in the session row.
    pub fn digest(&self) -> String {
        let digest = Sha256::digest(self.0.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl fmt::Debug for SessionSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SessionSecret(<redacted>)")
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A committed session with its one-time raw secret.
#[derive(Clone)]
pub struct IssuedSession {
    session_id: String,
    secret: SessionSecret,
    context: RequestContext,
    expires_at: String,
    idle_expires_at: String,
}

impl IssuedSession {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn secret(&self) -> &SessionSecret {
        &self.secret
    }

    pub fn context(&self) -> &RequestContext {
        &self.context
    }

    pub fn expires_at(&self) -> &str {
        &self.expires_at
    }

    pub fn idle_expires_at(&self) -> &str {
        &self.idle_expires_at
    }
}

impl fmt::Debug for IssuedSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IssuedSession")
            .field("session_id", &self.session_id)
            .field("secret", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("idle_expires_at", &self.idle_expires_at)
            .finish_non_exhaustive()
    }
}

/// A live session resolved into trusted request context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedSession {
    context: RequestContext,
    session_id: String,
}

impl AuthenticatedSession {
    pub fn context(&self) -> &RequestContext {
        &self.context
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

/// Non-secret session metadata for listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub session_id: String,
    pub created_at: String,
    pub expires_at: String,
    pub idle_expires_at: String,
    pub last_used_at: String,
}

impl PasswordAuthority {
    /// Authenticates a human and issues one session, blocking the caller.
    pub fn login(
        &self,
        email: &str,
        password: &str,
        client: Option<&str>,
        audience: &str,
    ) -> Result<IssuedSession, IdentityError> {
        let email = email.to_owned();
        let password = zeroize::Zeroizing::new(password.to_owned());
        let client = client.map(str::to_owned);
        let audience = audience.to_owned();
        self.run_job(move |state| login_on(state, email, password, client, audience))
    }

    /// Async-safe login. The MA-IMP-03C-2 integration point.
    pub async fn login_async(
        &self,
        email: &str,
        password: &str,
        client: Option<&str>,
        audience: &str,
    ) -> Result<IssuedSession, IdentityError> {
        let email = email.to_owned();
        let password = zeroize::Zeroizing::new(password.to_owned());
        let client = client.map(str::to_owned);
        let audience = audience.to_owned();
        self.run_job_async(move |state| login_on(state, email, password, client, audience))
            .await
    }

    /// Resolves a presented secret into trusted human request context.
    pub fn resolve_session(
        &self,
        presented: &str,
        audience: &str,
    ) -> Result<AuthenticatedSession, IdentityError> {
        let presented = presented.to_owned();
        let audience = audience.to_owned();
        self.run_job(move |state| resolve_on(state, presented, audience))
    }

    /// Async-safe session resolution.
    pub async fn resolve_session_async(
        &self,
        presented: &str,
        audience: &str,
    ) -> Result<AuthenticatedSession, IdentityError> {
        let presented = presented.to_owned();
        let audience = audience.to_owned();
        self.run_job_async(move |state| resolve_on(state, presented, audience))
            .await
    }

    /// Rotates the presented session secret.
    pub fn refresh_session(
        &self,
        presented: &str,
        audience: &str,
    ) -> Result<IssuedSession, IdentityError> {
        let presented = presented.to_owned();
        let audience = audience.to_owned();
        self.run_job(move |state| refresh_on(state, presented, audience))
    }

    /// Async-safe session rotation.
    pub async fn refresh_session_async(
        &self,
        presented: &str,
        audience: &str,
    ) -> Result<IssuedSession, IdentityError> {
        let presented = presented.to_owned();
        let audience = audience.to_owned();
        self.run_job_async(move |state| refresh_on(state, presented, audience))
            .await
    }

    /// Revokes the presented session.
    pub fn logout(&self, presented: &str) -> Result<(), IdentityError> {
        let presented = presented.to_owned();
        self.run_job(move |state| logout_on(state, presented))
    }

    /// Async-safe logout.
    pub async fn logout_async(&self, presented: &str) -> Result<(), IdentityError> {
        let presented = presented.to_owned();
        self.run_job_async(move |state| logout_on(state, presented))
            .await
    }

    /// Revokes one session owned by the presented session's user.
    pub fn revoke_session(
        &self,
        presented: &str,
        target_session_id: &str,
    ) -> Result<(), IdentityError> {
        let presented = presented.to_owned();
        let target = validate_session_identifier(target_session_id)?.to_owned();
        self.run_job(move |state| revoke_on(state, presented, target))
    }

    /// Lists the presented user's active sessions without secrets.
    pub fn list_sessions(&self, presented: &str) -> Result<Vec<SessionSummary>, IdentityError> {
        let presented = presented.to_owned();
        self.run_job(move |state| list_on(state, presented))
    }

    /// Revokes every other session of the presented user.
    pub fn revoke_other_sessions(&self, presented: &str) -> Result<usize, IdentityError> {
        let presented = presented.to_owned();
        self.run_job(move |state| revoke_others_on(state, presented))
    }

    /// Runs bounded maintenance of expired state.
    pub fn maintain(&self, limit: usize) -> Result<MaintenanceOutcome, IdentityError> {
        self.run_job(move |state| {
            lock_authority(state)
                .store
                .maintain_sessions(limit)
                .map_err(map_accounts)
        })
    }

    /// Async session listing. The MA-IMP-03C-2 integration point.
    pub async fn list_sessions_async(
        &self,
        presented: &str,
    ) -> Result<Vec<SessionSummary>, IdentityError> {
        let presented = presented.to_owned();
        self.run_job_async(move |state| list_on(state, presented))
            .await
    }

    /// Async owned-session revocation.
    pub async fn revoke_session_async(
        &self,
        presented: &str,
        target_session_id: &str,
    ) -> Result<(), IdentityError> {
        let presented = presented.to_owned();
        let target = validate_session_identifier(target_session_id)?.to_owned();
        self.run_job_async(move |state| revoke_on(state, presented, target))
            .await
    }
    fn run_job<T, F>(&self, job: F) -> Result<T, IdentityError>
    where
        T: Send + 'static,
        F: FnOnce(&Mutex<AuthorityState>) -> Result<T, IdentityError> + Send + 'static,
    {
        let state = std::sync::Arc::clone(&self.state);
        self.executor.run(move || job(&state))?
    }

    async fn run_job_async<T, F>(&self, job: F) -> Result<T, IdentityError>
    where
        T: Send + 'static,
        F: FnOnce(&Mutex<AuthorityState>) -> Result<T, IdentityError> + Send + 'static,
    {
        let state = std::sync::Arc::clone(&self.state);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.executor.submit_completing(
            move || job(&state),
            move |result| {
                let _ = sender.send(result);
            },
        )?;
        receiver
            .await
            .map_err(|_| IdentityError::PasswordExecutionFailed)?
    }
}

fn login_on(
    state: &Mutex<AuthorityState>,
    email: String,
    password: zeroize::Zeroizing<String>,
    client: Option<String>,
    audience: String,
) -> Result<IssuedSession, IdentityError> {
    validate_audience(&audience)?;
    let identifier = EmailIdentifier::parse(&email).ok();
    let email_subject = identifier
        .as_ref()
        .map(|identifier| subject_digest(identifier.as_str()));
    let ip_subject = match client.as_deref() {
        Some(value) => {
            let address = value
                .trim()
                .parse::<std::net::IpAddr>()
                .map_err(|_| IdentityError::InvalidClientAddress)?;
            Some(subject_digest(&address.to_string()))
        }
        None => None,
    };

    // Phase 1: check durable delays, reserve in-memory attempts and load
    // credential facts under a short lock.
    let (policy, dummy, candidate, reservation) = {
        let guard = lock_authority(state);
        let now = now_timestamp();
        guard
            .store
            .check_authentication_delay(email_subject.as_deref(), ip_subject.as_deref(), &now)
            .map_err(map_accounts)?;
        // Admission invariant: confirmed durable failures plus in-flight
        // reservations never exceed the approved limit for a subject.
        let email_confirmed = match &email_subject {
            Some(subject) => guard
                .store
                .confirmed_failures("login_email", subject, &now)
                .map_err(map_accounts)?,
            None => 0,
        };
        let ip_confirmed = match &ip_subject {
            Some(subject) => guard
                .store
                .confirmed_failures("login_ip", subject, &now)
                .map_err(map_accounts)?,
            None => 0,
        };
        let reservation = std::sync::Arc::clone(&guard.reservations).try_reserve(
            email_subject.as_deref(),
            ip_subject.as_deref(),
            LOGIN_EMAIL_LIMIT.saturating_sub(email_confirmed).max(1),
            LOGIN_IP_LIMIT.saturating_sub(ip_confirmed).max(1),
        )?;
        let candidate = match &identifier {
            Some(identifier) => match guard.store.find_user_by_normalized_email(identifier) {
                Ok(Some(user)) if user.status == "active" => {
                    match guard.store.active_password_credential(&user.user_id) {
                        Ok(Some(credential)) => Some((user, credential)),
                        _ => None,
                    }
                }
                _ => None,
            },
            None => None,
        };
        let policy = guard.policy;
        let dummy = guard.dummy_credential.clone();
        (policy, dummy, candidate, reservation)
    };

    // Phase 2: bounded password verification without holding account access.
    let verified = match &candidate {
        Some((_user, credential)) => {
            match credential.verify_and_prepare_upgrade(&password, &policy) {
                Ok(prepared) => prepared,
                Err(_) => {
                    policy
                        .verify_dummy(&dummy, &password)
                        .map_err(|_| IdentityError::InvalidCredentials)?;
                    None
                }
            }
        }
        None => {
            policy
                .verify_dummy(&dummy, &password)
                .map_err(|_| IdentityError::InvalidCredentials)?;
            None
        }
    };

    // Phase 3: coordinated completion under a short lock.
    match verified {
        Some(verified) => {
            let (user, _credential) = candidate.expect("candidate exists for a verified password");
            let secret = SessionSecret::generate()?;
            let outcome = {
                let mut guard = lock_authority(state);
                guard
                    .store
                    .complete_presented_login(
                        &verified,
                        secret.expose_secret(),
                        email_subject.as_deref(),
                        ip_subject.as_deref(),
                    )
                    .map_err(map_accounts)?
            };
            let context = human_context(&user.principal_id, &audience, request_identifier())?;
            let _settled = reservation.settle();
            Ok(IssuedSession {
                session_id: outcome.session_id,
                secret,
                context,
                expires_at: outcome.expires_at,
                idle_expires_at: outcome.idle_expires_at,
            })
        }
        None => {
            let mut guard = lock_authority(state);
            guard
                .store
                .settle_failed_login(
                    email_subject.as_deref(),
                    ip_subject.as_deref(),
                    &request_identifier(),
                    LOGIN_EMAIL_LIMIT,
                    LOGIN_IP_LIMIT,
                )
                .map_err(map_accounts)?;
            drop(guard);
            // Durable settlement is visible before the in-flight slot is
            // released, so a competitor cannot reserve a freed slot against
            // the old counter value.
            let _settled = reservation.settle();
            Err(IdentityError::InvalidCredentials)
        }
    }
}

fn resolve_on(
    state: &Mutex<AuthorityState>,
    presented: String,
    audience: String,
) -> Result<AuthenticatedSession, IdentityError> {
    validate_audience(&audience)?;
    let mut guard = lock_authority(state);
    let row = match guard
        .store
        .resolve_presented_session(&presented)
        .map_err(map_accounts)?
    {
        SessionResolution::Resolved(row) => row,
        SessionResolution::UnsupportedContext => {
            return Err(IdentityError::UnsupportedActiveContext)
        }
        _ => return Err(IdentityError::InvalidCredentials),
    };
    let context = human_context(&row.principal_id, &audience, request_identifier())?;
    Ok(AuthenticatedSession {
        context,
        session_id: row.session_id,
    })
}

fn refresh_on(
    state: &Mutex<AuthorityState>,
    presented: String,
    audience: String,
) -> Result<IssuedSession, IdentityError> {
    validate_audience(&audience)?;
    let new_secret = SessionSecret::generate()?;
    let mut guard = lock_authority(state);
    let row = match guard
        .store
        .rotate_presented_session(&presented, new_secret.expose_secret())
        .map_err(map_accounts)?
    {
        SessionRotation::Rotated(row) => row,
        SessionRotation::UnsupportedContext => return Err(IdentityError::UnsupportedActiveContext),
        _ => return Err(IdentityError::InvalidCredentials),
    };
    let context = human_context(&row.principal_id, &audience, request_identifier())?;
    Ok(IssuedSession {
        session_id: row.session_id,
        secret: new_secret,
        context,
        expires_at: row.expires_at,
        idle_expires_at: row.idle_expires_at,
    })
}

fn logout_on(state: &Mutex<AuthorityState>, presented: String) -> Result<(), IdentityError> {
    let mut guard = lock_authority(state);
    match guard
        .store
        .terminate_presented_session(&presented)
        .map_err(map_accounts)?
    {
        SessionTermination::Terminated(_) | SessionTermination::AlreadyInactive => Ok(()),
    }
}

fn revoke_on(
    state: &Mutex<AuthorityState>,
    presented: String,
    target: String,
) -> Result<(), IdentityError> {
    let mut guard = lock_authority(state);
    match guard
        .store
        .revoke_owned_presented_session(&presented, &target)
        .map_err(map_accounts)?
    {
        OwnedRevocation::Revoked => Ok(()),
        OwnedRevocation::NotFoundOrNotOwned => Err(IdentityError::InvalidCredentials),
    }
}

fn list_on(
    state: &Mutex<AuthorityState>,
    presented: String,
) -> Result<Vec<SessionSummary>, IdentityError> {
    let mut guard = lock_authority(state);
    let rows = guard
        .store
        .list_presented_sessions(&presented)
        .map_err(map_accounts)?;
    Ok(rows
        .into_iter()
        .map(|row: SessionRow| SessionSummary {
            session_id: row.session_id,
            created_at: row.created_at,
            expires_at: row.expires_at,
            idle_expires_at: row.idle_expires_at,
            last_used_at: row.last_used_at,
        })
        .collect())
}

fn revoke_others_on(
    state: &Mutex<AuthorityState>,
    presented: String,
) -> Result<usize, IdentityError> {
    let mut guard = lock_authority(state);
    guard
        .store
        .revoke_all_other_presented_sessions(&presented)
        .map_err(map_accounts)
}

pub(crate) fn human_context(
    principal_id: &str,
    audience: &str,
    request_id: String,
) -> Result<RequestContext, IdentityError> {
    let principal_id =
        PrincipalId::new(principal_id).map_err(|_| IdentityError::InvalidCredentials)?;
    let principal = HumanPrincipal::verified(principal_id);
    Ok(RequestContext::verified(
        Principal::Human(principal),
        audience.to_owned(),
        request_id,
    ))
}

fn subject_digest(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn request_identifier() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("login-{}-{count}", now_timestamp())
}

pub(crate) fn validate_audience(audience: &str) -> Result<(), IdentityError> {
    validate_audience_value(audience)
}

fn validate_session_identifier(value: &str) -> Result<&str, IdentityError> {
    if value.is_empty()
        || value.len() > MAX_SESSION_IDENTIFIER_BYTES
        || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(IdentityError::InvalidCredentials);
    }
    Ok(value)
}

fn map_accounts(error: AccountsError) -> IdentityError {
    match error {
        AccountsError::AuditFailure => IdentityError::AuditFailure,
        AccountsError::UnsupportedActiveContext => IdentityError::UnsupportedActiveContext,
        AccountsError::RateLimited {
            retry_after_seconds,
        } => IdentityError::AuthenticationRateLimited {
            retry_after_seconds,
        },
        AccountsError::AuthenticationFailed
        | AccountsError::AccountUnavailable
        | AccountsError::CredentialChanged => IdentityError::InvalidCredentials,
        _ => IdentityError::AccountsUnavailable,
    }
}
