//! Trusted personal repository resolution.
//!
//! This module composes the accounts session resolution and the repository
//! registry lookup with trusted principal construction. A presented session
//! must belong to an active human with no organization or team context, and
//! the owner's registry row must describe one canonical personal repository
//! before a binding is exposed.
//!
//! Boundaries:
//!
//! - [`VerifiedRepositoryBinding`] has private fields and no public
//!   constructor. Only the resolver in this module can produce one, and it has
//!   no serialization or untrusted conversion.
//! - The binding records the deployment root it was resolved against, compares
//!   it exactly, and never renders it.
//! - Registry rows are untrusted persistence data. They are validated again
//!   here even though the storage lookup already screens them.
//! - No filesystem call is made. Resolution never opens, creates, resolves or
//!   canonicalizes a repository path.
//! - Every operation runs as one bounded worker job. The async API awaits a
//!   completion channel and never blocks a runtime thread.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ma_accounts::{
    validate_repository_reference_pair, AccountsError, RepositoryRegistryRow, SessionResolution,
};

use crate::password::{lock_authority, AuthorityState, DeploymentRoot, PasswordAuthority};
use crate::principal::AgentPrincipal;
use crate::session::{human_context, request_identifier, validate_audience};

/// Outcome of resolving a presented session to a personal repository.
#[derive(Debug)]
pub enum PersonalRepositoryResolution {
    /// The session owner has no personal repository registry row.
    NotProvisioned,
    /// The owner's repository is still being provisioned.
    Provisioning,
    /// The owner's repository is active and its binding is verified.
    Active(VerifiedRepositoryBinding),
    /// The owner's repository provisioning failed.
    Failed,
}

/// A verified personal repository binding.
///
/// Private fields, no public constructor, no serialization and no untrusted
/// conversion. It is produced only by the resolver in this module, after the
/// presented session, the registry row and the deployment binding agree. It
/// carries no file handle and proves no physical repository was opened.
pub struct VerifiedRepositoryBinding {
    repository_id: String,
    owner_user_id: String,
    owner_principal_id: String,
    repository_kind: String,
    root_ref: String,
    database_ref: String,
    deployment_root: PathBuf,
}

impl VerifiedRepositoryBinding {
    /// Private constructor. The resolver in this module is the only caller.
    fn new(
        repository_id: String,
        owner_user_id: String,
        owner_principal_id: String,
        repository_kind: String,
        root_ref: String,
        database_ref: String,
        deployment_root: PathBuf,
    ) -> Result<Self, RepositoryAuthorizationError> {
        if repository_id.is_empty()
            || owner_user_id.is_empty()
            || owner_principal_id.is_empty()
            || repository_kind != "user"
            || root_ref.is_empty()
            || database_ref.is_empty()
            || root_ref == database_ref
            || deployment_root.as_os_str().is_empty()
        {
            return Err(RepositoryAuthorizationError::InvalidBinding);
        }
        Ok(Self {
            repository_id,
            owner_user_id,
            owner_principal_id,
            repository_kind,
            root_ref,
            database_ref,
            deployment_root,
        })
    }

    pub fn repository_id(&self) -> &str {
        &self.repository_id
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn owner_principal_id(&self) -> &str {
        &self.owner_principal_id
    }

    pub fn repository_kind(&self) -> &str {
        &self.repository_kind
    }

    pub fn root_ref(&self) -> &str {
        &self.root_ref
    }

    pub fn database_ref(&self) -> &str {
        &self.database_ref
    }

    /// Exact comparison against the authority's canonical deployment root.
    pub fn is_bound_to_deployment(&self, deployment_root: &Path) -> bool {
        self.deployment_root == deployment_root
    }
}

impl fmt::Debug for VerifiedRepositoryBinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VerifiedRepositoryBinding")
            .field("repository_id", &self.repository_id)
            .field("owner_user_id", &self.owner_user_id)
            .field("owner_principal_id", &self.owner_principal_id)
            .field("repository_kind", &self.repository_kind)
            .field("root_ref", &self.root_ref)
            .field("database_ref", &self.database_ref)
            .field("deployment", &"<bound>")
            .finish()
    }
}

/// Failure of trusted personal repository resolution.
///
/// Messages are static. They carry no path, session secret or database
/// content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryAuthorizationError {
    /// The presented session is unknown, expired, revoked, disabled or
    /// otherwise unusable.
    AuthenticationFailed,
    /// The session names organization or team context this deployment cannot
    /// verify.
    UnsupportedActiveContext,
    /// The requested audience is empty, oversized, non-ASCII or malformed.
    InvalidAudience,
    /// The requested audience is not the configured deployment audience.
    UnexpectedAudience,
    /// The accounts authority could not be read.
    AccountsUnavailable,
    /// The persisted repository registry is inconsistent.
    InvalidRegistry,
    /// The verified binding invariants do not hold.
    InvalidBinding,
    /// The bounded worker or its completion channel is unavailable.
    AuthorityUnavailable,
}

impl fmt::Display for RepositoryAuthorizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthenticationFailed => formatter.write_str("authentication failed"),
            Self::UnsupportedActiveContext => {
                formatter.write_str("active organization or team context is not supported")
            }
            Self::InvalidAudience => formatter.write_str("context audience is invalid"),
            Self::UnexpectedAudience => {
                formatter.write_str("context audience is not the configured deployment audience")
            }
            Self::AccountsUnavailable => formatter.write_str("accounts authority is unavailable"),
            Self::InvalidRegistry => {
                formatter.write_str("repository registry record is inconsistent")
            }
            Self::InvalidBinding => formatter.write_str("repository binding is invalid"),
            Self::AuthorityUnavailable => {
                formatter.write_str("repository resolution authority is unavailable")
            }
        }
    }
}

impl std::error::Error for RepositoryAuthorizationError {}

impl PasswordAuthority {
    /// Resolves a presented session to the owner's personal repository.
    ///
    /// One bounded worker job owns the complete operation: audience
    /// validation, session resolution, principal construction and registry
    /// lookup. The async caller awaits the completion channel.
    pub async fn resolve_personal_repository_async(
        &self,
        presented_session: &str,
        audience: &str,
    ) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
        let presented = presented_session.to_owned();
        let audience = audience.to_owned();
        let deployment = self.deployment.clone();
        let state = std::sync::Arc::clone(&self.state);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        // Publish through submit_completing, not a channel send inside the
        // job. The admission slot is returned before completion becomes
        // observable, so a caller that immediately resubmits can never see
        // the previous job still occupying capacity.
        self.executor
            .submit_completing(
                move || resolve_personal_repository_on(&state, deployment, presented, audience),
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .map_err(|_| RepositoryAuthorizationError::AuthorityUnavailable)?;
        receiver
            .await
            .map_err(|_| RepositoryAuthorizationError::AuthorityUnavailable)?
    }
}

/// One complete personal repository resolution on a worker thread.
fn resolve_personal_repository_on(
    state: &Mutex<AuthorityState>,
    deployment: DeploymentRoot,
    presented: String,
    audience: String,
) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
    validate_audience(&audience).map_err(|_| RepositoryAuthorizationError::InvalidAudience)?;
    // The trusted expected audience is the configured deployment audience,
    // never a universal constant and never the requested argument itself.
    if audience != deployment.audience() {
        return Err(RepositoryAuthorizationError::UnexpectedAudience);
    }
    let mut guard = lock_authority(state);
    let row = match guard.store.resolve_presented_session(&presented) {
        Ok(SessionResolution::Resolved(row)) => row,
        Ok(SessionResolution::UnsupportedContext) => {
            return Err(RepositoryAuthorizationError::UnsupportedActiveContext)
        }
        Ok(_) => return Err(RepositoryAuthorizationError::AuthenticationFailed),
        Err(AccountsError::AuthenticationFailed | AccountsError::AccountUnavailable) => {
            return Err(RepositoryAuthorizationError::AuthenticationFailed)
        }
        Err(AccountsError::UnsupportedActiveContext) => {
            return Err(RepositoryAuthorizationError::UnsupportedActiveContext)
        }
        Err(AccountsError::InconsistentSchema(_)) => {
            return Err(RepositoryAuthorizationError::InvalidRegistry)
        }
        Err(_) => return Err(RepositoryAuthorizationError::AccountsUnavailable),
    };
    // Defense in depth: the resolved row must still describe an active human
    // without organization or team context.
    if row.user_status != "active" {
        return Err(RepositoryAuthorizationError::AuthenticationFailed);
    }
    if row.active_org_id.is_some() || row.active_team_id.is_some() {
        return Err(RepositoryAuthorizationError::UnsupportedActiveContext);
    }
    let owner_user_id = row.user_id;
    let context = human_context(&row.principal_id, &audience, request_identifier())
        .map_err(|_| RepositoryAuthorizationError::AuthenticationFailed)?;
    let owner_principal_id = context.principal().principal_id().as_str().to_owned();
    resolution_for_owner(
        &guard.store,
        &deployment,
        &owner_user_id,
        &owner_principal_id,
    )
}

/// Shared registry validation for both the human session resolver and the
/// agent owner resolver (MA-MVP-C). One code path validates the owner's
/// registry row (kind, owner binding, canonical timestamps before the
/// state mapping) and binds only an active row.
fn resolution_for_owner(
    store: &ma_accounts::AccountsStore,
    deployment: &DeploymentRoot,
    owner_user_id: &str,
    owner_principal_id: &str,
) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
    let registry = match store.find_personal_repository(owner_user_id) {
        Ok(Some(registry)) => registry,
        Ok(None) => return Ok(PersonalRepositoryResolution::NotProvisioned),
        Err(AccountsError::InconsistentSchema(_)) => {
            return Err(RepositoryAuthorizationError::InvalidRegistry)
        }
        Err(_) => return Err(RepositoryAuthorizationError::AccountsUnavailable),
    };
    if registry.kind != "user" || registry.owner_id != owner_user_id {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    // Registry timestamps are untrusted persistence data. Validate them
    // before the state mapping so no malformed row maps to a state, and
    // validate each present value independently.
    if !is_canonical_timestamp(&registry.created_at) {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    if let Some(activated_at) = registry.activated_at.as_deref() {
        if !is_canonical_timestamp(activated_at) {
            return Err(RepositoryAuthorizationError::InvalidRegistry);
        }
    }
    match registry.provisioning_state.as_str() {
        "provisioning" => {
            // Defense in depth: the state mapper never binds these states, but
            // an activated timestamp here still contradicts the state.
            if registry.activated_at.is_some() {
                return Err(RepositoryAuthorizationError::InvalidRegistry);
            }
            Ok(PersonalRepositoryResolution::Provisioning)
        }
        "failed" => {
            if registry.activated_at.is_some() {
                return Err(RepositoryAuthorizationError::InvalidRegistry);
            }
            Ok(PersonalRepositoryResolution::Failed)
        }
        "active" => bind_active_repository(registry, owner_user_id, owner_principal_id, deployment),
        _ => Err(RepositoryAuthorizationError::InvalidRegistry),
    }
}

impl PasswordAuthority {
    /// Resolves the personal repository of a verified agent's owner
    /// (MA-MVP-C). Keyed by `owner_user_id` from the verified
    /// [`AgentPrincipal`] only; runs the same registry validation as the
    /// human session resolver via the shared helper, plus an active-owner
    /// check. No session, audience or liveness concept exists here.
    pub async fn resolve_repository_for_owner(
        &self,
        agent: &AgentPrincipal,
    ) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
        let owner_user_id = agent.owner_user_id().to_owned();
        let deployment = self.deployment.clone();
        let state = std::sync::Arc::clone(&self.state);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.executor
            .submit_completing(
                move || resolve_repository_for_owner_on(&state, &deployment, &owner_user_id),
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .map_err(|_| RepositoryAuthorizationError::AuthorityUnavailable)?;
        receiver
            .await
            .map_err(|_| RepositoryAuthorizationError::AuthorityUnavailable)?
    }
}

/// One owner-keyed resolution on a worker thread. The owner must be an
/// active account; organization/team context has no meaning for an agent
/// credential and is not consulted.
fn resolve_repository_for_owner_on(
    state: &Mutex<AuthorityState>,
    deployment: &DeploymentRoot,
    owner_user_id: &str,
) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
    let guard = lock_authority(state);
    let user = match guard.store.user(owner_user_id) {
        Ok(Some(user)) => user,
        Ok(None) => return Err(RepositoryAuthorizationError::AuthenticationFailed),
        Err(AccountsError::InconsistentSchema(_)) => {
            return Err(RepositoryAuthorizationError::InvalidRegistry)
        }
        Err(_) => return Err(RepositoryAuthorizationError::AccountsUnavailable),
    };
    if user.status != "active" {
        return Err(RepositoryAuthorizationError::AuthenticationFailed);
    }
    resolution_for_owner(&guard.store, deployment, &user.user_id, &user.principal_id)
}

/// Validates one active registry row and produces the verified binding.
///
/// Every rule is a registry invariant that must hold before a repository can
/// be treated as the owner's personal repository. No path is touched.
fn bind_active_repository(
    registry: RepositoryRegistryRow,
    owner_user_id: &str,
    owner_principal_id: &str,
    deployment: &DeploymentRoot,
) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
    if !is_canonical_uuid_v7(&registry.repository_id) {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    if registry.kind != "user"
        || registry.owner_id != owner_user_id
        || registry.provisioning_state != "active"
    {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    // Both timestamps were validated strictly before the state mapping. Active
    // still requires a present activation at or after creation, and the
    // canonical fixed-width UTC form makes lexical order chronological order.
    let Some(activated_at) = registry.activated_at.as_deref() else {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    };
    if activated_at < registry.created_at.as_str() {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    let expected_root = format!("repositories/{}", registry.repository_id);
    if registry.root_ref != expected_root {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    let expected_database = format!("{}/.state/repository.sqlite3", registry.root_ref);
    if registry.database_ref != expected_database {
        return Err(RepositoryAuthorizationError::InvalidRegistry);
    }
    validate_repository_reference_pair(&registry.root_ref, &registry.database_ref)
        .map_err(|_| RepositoryAuthorizationError::InvalidRegistry)?;
    let binding = VerifiedRepositoryBinding::new(
        registry.repository_id,
        owner_user_id.to_owned(),
        owner_principal_id.to_owned(),
        registry.kind,
        registry.root_ref,
        registry.database_ref,
        deployment.path().to_path_buf(),
    )?;
    Ok(PersonalRepositoryResolution::Active(binding))
}

/// Whether a value is one canonical schema timestamp exactly as written.
///
/// The canonical parser accepts some non-canonical inputs (a leap second, a
/// 24:00 hour, an out-of-range day that rolls over, offsets, fractional
/// seconds), so the shape and the clock ranges are checked strictly first and
/// the calendar date is then confirmed by the canonical round-trip. Accepted
/// form: exactly `YYYY-MM-DDTHH:MM:SSZ`, with hour 00-23, minute 00-59 and
/// second 00-59. That rejects leap seconds, offsets, fractional seconds,
/// whitespace, NUL, trailing content and impossible dates.
fn is_canonical_timestamp(value: &str) -> bool {
    const SEPARATORS: [(usize, u8); 6] = [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'Z'),
    ];
    let bytes = value.as_bytes();
    if bytes.len() != 20 {
        return false;
    }
    for (index, expected) in SEPARATORS {
        if bytes[index] != expected {
            return false;
        }
    }
    for (index, byte) in bytes.iter().enumerate() {
        if SEPARATORS.iter().any(|(separator, _)| *separator == index) {
            continue;
        }
        if !byte.is_ascii_digit() {
            return false;
        }
    }
    let two_digits =
        |offset: usize| u32::from(bytes[offset] - b'0') * 10 + u32::from(bytes[offset + 1] - b'0');
    if two_digits(11) > 23 || two_digits(14) > 59 || two_digits(17) > 59 {
        return false;
    }
    matches!(
        ma_accounts::canonical_timestamp(value),
        Ok(canonical) if canonical == value
    )
}

/// Whether a value is one canonical lowercase UUID version 7.
///
/// Length 36, hyphens exactly at 8, 13, 18 and 23, lowercase hexadecimal
/// elsewhere, version nibble 7 and variant 8, 9, a or b.
fn is_canonical_uuid_v7(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !(byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)) {
                    return false;
                }
            }
        }
    }
    bytes[14] == b'7' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
}

/// A one-use grant for an exclusively reserved new repository. It cannot
/// be converted into the active binding required for normal inspection.
pub struct ProvisioningGrant {
    reservation: ma_accounts::RepositoryReservation,
    deployment: DeploymentRoot,
}

impl ProvisioningGrant {
    pub fn repository_id(&self) -> &str {
        self.reservation.repository_id()
    }
    pub fn owner_user_id(&self) -> &str {
        self.reservation.owner_user_id()
    }
    pub fn owner_principal_id(&self) -> &str {
        self.reservation.owner_principal_id()
    }
    pub fn root_ref(&self) -> &str {
        self.reservation.root_ref()
    }
    pub fn database_ref(&self) -> &str {
        self.reservation.database_ref()
    }
    pub fn is_bound_to_deployment(&self, root: &Path) -> bool {
        self.deployment.path() == root
    }
}

fn setup_error(error: AccountsError) -> RepositoryAuthorizationError {
    match error {
        AccountsError::AuthenticationFailed
        | AccountsError::SessionUnavailable
        | AccountsError::AccountUnavailable => RepositoryAuthorizationError::AuthenticationFailed,
        AccountsError::InconsistentSchema(_) => RepositoryAuthorizationError::InvalidRegistry,
        _ => RepositoryAuthorizationError::AccountsUnavailable,
    }
}

impl PasswordAuthority {
    /// Only the authority executor receives the presented secret. The
    /// lifetime guard keeps admission or the physical lock charged through
    /// the transaction, including when the async caller disconnects.
    async fn setup_job<T: Send + 'static>(
        &self,
        session: &crate::SessionSecret,
        lifetime: impl Send + 'static,
        job: impl FnOnce(
                &Mutex<AuthorityState>,
                DeploymentRoot,
                &str,
            ) -> Result<T, RepositoryAuthorizationError>
            + Send
            + 'static,
    ) -> Result<T, RepositoryAuthorizationError> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let state = self.state.clone();
        let deployment = self.deployment.clone();
        let session = session.clone();
        self.executor
            .submit_completing(
                move || {
                    let result = job(&state, deployment, session.expose_secret());
                    drop(lifetime);
                    result
                },
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .map_err(|_| RepositoryAuthorizationError::AuthorityUnavailable)?;
        receiver
            .await
            .map_err(|_| RepositoryAuthorizationError::AuthorityUnavailable)?
    }

    /// Reserve only a missing personal repository. The ordinary resolver
    /// remains the sole issuer of active bindings.
    pub async fn reserve_personal_repository(
        &self,
        session: &crate::SessionSecret,
        admission: impl Send + 'static,
    ) -> Result<Option<ProvisioningGrant>, RepositoryAuthorizationError> {
        self.setup_job(session, admission, |state, deployment, presented| {
            let resolved = resolve_personal_repository_on(
                state,
                deployment.clone(),
                presented.to_owned(),
                deployment.audience().to_owned(),
            )?;
            if !matches!(resolved, PersonalRepositoryResolution::NotProvisioned) {
                return Ok(None);
            }
            let Some(reservation) = lock_authority(state)
                .store
                .reserve_personal_repository(presented)
                .map_err(setup_error)?
            else {
                return Ok(None);
            };
            if !is_canonical_uuid_v7(reservation.repository_id()) {
                return Err(RepositoryAuthorizationError::InvalidRegistry);
            }
            human_context(
                reservation.owner_principal_id(),
                deployment.audience(),
                request_identifier(),
            )
            .map_err(|_| RepositoryAuthorizationError::AuthenticationFailed)?;
            Ok(Some(ProvisioningGrant {
                reservation,
                deployment,
            }))
        })
        .await
    }

    /// Consume a single reservation and matching creation evidence. Storage
    /// transfers the held lock so cancellation cannot race the accounts commit.
    pub async fn activate_personal_repository(
        &self,
        session: &crate::SessionSecret,
        grant: ProvisioningGrant,
        evidence: crate::ActivationEvidence,
        lifetime: impl Send + 'static,
    ) -> Result<(), RepositoryAuthorizationError> {
        if !self.is_configured_for(&grant.deployment) {
            return Err(RepositoryAuthorizationError::InvalidBinding);
        }
        self.setup_job(session, lifetime, move |state, _, presented| {
            lock_authority(state)
                .store
                .activate_personal_repository(presented, grant.reservation, evidence)
                .map_err(setup_error)
        })
        .await
    }
}
