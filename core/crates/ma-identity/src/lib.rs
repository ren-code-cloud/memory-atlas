//! Trusted identity and authorization construction boundary.
//!
//! This crate is the exclusive construction authority for verified human and
//! agent identities, request context, authorization evidence, verified
//! decisions and restricted recovery proofs. Fields are private, no public
//! constructor exists, and no downstream crate can supply a verifier.
//!
//! The crate owns trusted human authentication foundations as well as
//! authorization. MA-IMP-03B adds password verification against the
//! deployment accounts store; a verified password yields a
//! [`AuthenticatedHuman`], never an approval decision or a session. The
//! approval authority still has no production verifier wired, so
//! [`ApprovalAuthority::unavailable`] fails closed for every attempt.
//!
//! # Password authentication boundary
//!
//! The verified human result cannot be constructed directly.
//!
//! ```compile_fail,E0451
//! use ma_identity::{AuthenticatedHuman, HumanPrincipal};
//!
//! fn build(principal: HumanPrincipal) -> AuthenticatedHuman {
//!     AuthenticatedHuman { principal, user_id: "user".into() }
//! }
//! ```
//!
//! It cannot be substituted for a verified approval decision.
//!
//! ```compile_fail,E0308
//! use ma_identity::{AuthenticatedHuman, VerifiedDecision};
//!
//! fn requires_decision(_: &VerifiedDecision) {}
//! fn substitute(human: &AuthenticatedHuman) {
//!     requires_decision(human);
//! }
//! ```
//!
//! It issues no session.
//!
//! ```compile_fail,E0599
//! use ma_identity::AuthenticatedHuman;
//!
//! fn session(human: &AuthenticatedHuman) {
//!     let _ = human.issue_session();
//! }
//! ```
//!
//! No verifier or caller-selected database handle can be injected.
//!
//! ```compile_fail,E0599
//! use ma_accounts::AccountsStore;
//! use ma_identity::PasswordAuthority;
//!
//! fn inject(store: AccountsStore) -> PasswordAuthority {
//!     PasswordAuthority::from_database(store)
//! }
//! ```
//!
//! ```compile_fail,E0599
//! use ma_identity::PasswordAuthority;
//!
//! fn inject(verifier: fn(&str, &str) -> bool) -> PasswordAuthority {
//!     PasswordAuthority::with_verifier(verifier)
//! }
//! ```
//!
//! A caller cannot supply a prevalidated credential result.
//!
//! ```compile_fail,E0599
//! use ma_identity::PasswordAuthority;
//!
//! fn trust(authority: &mut PasswordAuthority) {
//!     let _ = authority.authenticate_with_expected_hash(
//!         "user-1",
//!         "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
//!     );
//! }
//! ```
//!
//! An ordinary account row cannot manufacture a trusted principal.
//!
//! ```compile_fail,E0277
//! use ma_accounts::UserRow;
//! use ma_identity::HumanPrincipal;
//!
//! fn trust(row: UserRow) -> HumanPrincipal {
//!     row.into()
//! }
//! ```
//!
//! Positive control: the trusted authority composes the real API.
//!
//! ```no_run
//! use ma_identity::{BootstrapRequest, DeploymentRoot, PasswordAuthority};
//!
//! fn setup(password: &str) -> Result<(), ma_identity::IdentityError> {
//!     let deployment = DeploymentRoot::from_environment()?;
//!     let mut authority = PasswordAuthority::initialize(&deployment)?;
//!     let request = BootstrapRequest::new("Ada Lovelace", "ada@example.test", password, None);
//!     let outcome = authority.bootstrap_first_account(&request)?;
//!     assert!(!outcome.user_id().is_empty());
//!     let authenticated = authority.authenticate("ada@example.test", password)?;
//!     assert_eq!(authenticated.user_id(), outcome.user_id());
//!     let _principal = authenticated.principal();
//!     Ok(())
//! }
//! ```
//!
//! A bare filesystem path is not an authority.
//!
//! ```compile_fail,E0308
//! use ma_identity::PasswordAuthority;
//!
//! fn open(path: &std::path::Path) -> ma_identity::IdentityError {
//!     PasswordAuthority::open(path).unwrap_err()
//! }
//! ```
//!
//! The deployment root itself cannot be constructed from an arbitrary path.
//!
//! ```compile_fail,E0599
//! use ma_identity::DeploymentRoot;
//!
//! fn build(path: std::path::PathBuf) -> DeploymentRoot {
//!     DeploymentRoot::new(path)
//! }
//! ```
//!
//! Credential material cannot be forged from text.
//!
//! ```compile_fail,E0624
//! use ma_accounts::PasswordCredential;
//!
//! fn forge() -> PasswordCredential {
//!     PasswordCredential::from_stored(
//!         "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g".to_owned(),
//!     )
//! }
//! ```
//!
//! Bootstrap and verified-credential values are equally closed.
//!
//! ```compile_fail,E0451
//! use ma_accounts::{EmailIdentifier, NewBootstrapAccount, PasswordCredential};
//!
//! fn build(email: EmailIdentifier, credential: PasswordCredential) -> NewBootstrapAccount {
//!     NewBootstrapAccount {
//!         email,
//!         full_name: "Ada".into(),
//!         display_name: None,
//!         password_credential: credential,
//!     }
//! }
//! ```
//!
//! ```compile_fail,E0451
//! use ma_accounts::VerifiedPassword;
//!
//! fn build() -> VerifiedPassword {
//!     VerifiedPassword {
//!         credential_id: "credential".into(),
//!         user_id: "user".into(),
//!         credential: unimplemented!(),
//!         upgrade_target: None,
//!     }
//! }
//! ```
//!
//! # Session authority boundary
//!
//! Resolved sessions cannot be constructed directly.
//!
//! ```compile_fail,E0451
//! use ma_identity::{AuthenticatedSession, RequestContext};
//!
//! fn build(context: RequestContext) -> AuthenticatedSession {
//!     AuthenticatedSession { context, session_id: "session".into() }
//! }
//! ```
//!
//! Issued sessions are equally closed.
//!
//! ```compile_fail,E0451
//! use ma_accounts::IssuedSessionRecord;
//! use ma_identity::{IssuedSession, RequestContext};
//!
//! fn build(record: IssuedSessionRecord, context: RequestContext) -> IssuedSession {
//!     IssuedSession { record, context }
//! }
//! ```
//!
//! A session is not an approval decision.
//!
//! ```compile_fail,E0308
//! use ma_identity::{AuthenticatedSession, VerifiedDecision};
//!
//! fn requires_decision(_: &VerifiedDecision) {}
//! fn substitute(session: &AuthenticatedSession) {
//!     requires_decision(session);
//! }
//! ```
//!
//! No API mints a session for a caller-supplied user id.
//!
//! ```compile_fail,E0599
//! use ma_identity::PasswordAuthority;
//!
//! fn mint(authority: &PasswordAuthority) {
//!     let _ = authority.issue_session_for("user-1");
//! }
//! ```
//!
//! # What cannot be constructed
//!
//! Direct struct construction is rejected for every trusted type.
//!
//! ```compile_fail,E0451
//! use ma_domain::PrincipalId;
//! use ma_identity::HumanPrincipal;
//!
//! fn build(id: PrincipalId) -> HumanPrincipal {
//!     HumanPrincipal { principal_id: id }
//! }
//! ```
//!
//! Trusted fields cannot be mutated.
//!
//! ```compile_fail,E0616
//! use ma_domain::PrincipalId;
//! use ma_identity::HumanPrincipal;
//!
//! fn mutate(principal: &mut HumanPrincipal) {
//!     principal.principal_id = PrincipalId::new("other").unwrap();
//! }
//! ```
//!
//! The private agent type is equally closed.
//!
//! ```compile_fail,E0451
//! use ma_domain::PrincipalId;
//! use ma_identity::AgentPrincipal;
//!
//! fn build(id: PrincipalId) -> AgentPrincipal {
//!     AgentPrincipal {
//!         principal_id: id,
//!         integration_id: "integration".into(),
//!         owner_user_id: "owner".into(),
//!     }
//! }
//! ```
//!
//! The integration credential record and its verifier are crate-private,
//! so no downstream crate can forge an agent principal from a fabricated
//! record. The only minting path is
//! `PasswordAuthority::verify_integration_token` against the live store.
//!
//! ```compile_fail,E0432
//! use ma_identity::IntegrationCredentialRecord;
//!
//! fn forge() -> IntegrationCredentialRecord {
//!     IntegrationCredentialRecord {
//!         integration_id: "int-1".into(),
//!         owner_user_id: "victim".into(),
//!         scopes: "[\"read\"]".into(),
//!         status: "active".into(),
//!         credential_hash: Some("a".repeat(64)),
//!         previous_credential_hash: None,
//!         grace_expires_at: None,
//!     }
//! }
//! ```
//!
//! Request context, verified decisions and recovery proofs are closed.
//!
//! ```compile_fail,E0451
//! use ma_identity::RequestContext;
//!
//! fn build() -> RequestContext {
//!     RequestContext {
//!         principal: unimplemented!(),
//!         audience: "audience".into(),
//!         request_id: "request".into(),
//!     }
//! }
//! ```
//!
//! ```compile_fail,E0451
//! use ma_domain::*;
//! use ma_identity::VerifiedDecision;
//!
//! fn build() -> VerifiedDecision {
//!     VerifiedDecision {
//!         principal: unimplemented!(),
//!         proposal_id: ProposalId::new("a".repeat(64)).unwrap(),
//!         version: ProposalVersion::new(1).unwrap(),
//!         content_hash: ContentHash::new("b".repeat(64)).unwrap(),
//!         action: DecisionAction::Approve,
//!         idempotency_key: IdempotencyKey::new("key").unwrap(),
//!         presentation_id: PresentationId::new("p").unwrap(),
//!         challenge_id: ChallengeId::new("c").unwrap(),
//!         audience: "audience".into(),
//!     }
//! }
//! ```
//!
//! ```compile_fail,E0451
//! use ma_identity::RecoveryProof;
//!
//! fn build() -> RecoveryProof {
//!     RecoveryProof {
//!         repository_identity: "repo".into(),
//!         operation_id: "op".into(),
//!         decision_id: "decision".into(),
//!         principal: unimplemented!(),
//!         proposal_id: unimplemented!(),
//!         proposal_version: unimplemented!(),
//!         content_hash: unimplemented!(),
//!         action: unimplemented!(),
//!         memory_id: "memory".into(),
//!         transition: unimplemented!(),
//!     }
//! }
//! ```
//!
//! The private authorization binding cannot even be named.
//!
//! ```compile_fail,E0432
//! use ma_identity::AuthorizationEvidence;
//! ```
//!
//! Restricted constructors are not reachable.
//!
//! ```compile_fail,E0624
//! use ma_domain::PrincipalId;
//! use ma_identity::HumanPrincipal;
//!
//! fn mint() -> HumanPrincipal {
//!     HumanPrincipal::verified(PrincipalId::new("principal").unwrap())
//! }
//! ```
//!
//! No untrusted conversion or deserialization path exists.
//!
//! ```compile_fail,E0277
//! use ma_identity::VerifiedDecision;
//!
//! fn convert(value: String) -> VerifiedDecision {
//!     value.into()
//! }
//! ```
//!
//! An agent cannot stand in for a human.
//!
//! ```compile_fail,E0308
//! use ma_identity::{AgentPrincipal, HumanPrincipal};
//!
//! fn requires_human(_: &HumanPrincipal) {}
//! fn substitute(agent: &AgentPrincipal) {
//!     requires_human(agent);
//! }
//! ```
//!
//! # Positive control
//!
//! Legitimate consumers can import the public types and drive the fail-closed
//! authority.
//!
//! ```
//! use ma_domain::{
//!     ChallengeId, ContentHash, DecisionAction, DecisionRequest, IdempotencyKey,
//!     PresentationId, Proposal, ProposalId, ProposalVersion,
//! };
//! use ma_identity::{AgentPrincipal, ApprovalAuthority, HumanPrincipal, IdentityError, RequestContext, VerifiedDecision};
//!
//! fn accepts_human(_: &HumanPrincipal) {}
//! fn accepts_agent(_: &AgentPrincipal) {}
//! fn accepts_decision(_: &VerifiedDecision) {}
//! fn accepts_context(_: &RequestContext) {}
//!
//! let proposal = Proposal::pending(
//!     ProposalId::new("a".repeat(64)).unwrap(),
//!     ProposalVersion::new(1).unwrap(),
//!     ContentHash::new("b".repeat(64)).unwrap(),
//! );
//! let request = DecisionRequest::new(
//!     proposal.version(),
//!     proposal.content_hash().clone(),
//!     IdempotencyKey::new("approval-key").unwrap(),
//!     DecisionAction::Approve,
//! );
//! let outcome = ApprovalAuthority::unavailable().authorize(
//!     &proposal,
//!     &request,
//!     &PresentationId::new("presentation-1").unwrap(),
//!     &ChallengeId::new("challenge-1").unwrap(),
//!     b"credential",
//!     "memory-atlas-approval",
//!     50,
//! );
//! assert!(matches!(outcome, Err(IdentityError::VerifierUnavailable)));
//! ```

mod authority;
mod decision;
mod error;
mod evidence;
mod integration;
mod password;
mod persistence;
mod principal;
mod recovery;
pub use recovery::approval_store;
mod repository;
mod reservations;
mod session;

pub use authority::{ApprovalAuthority, AuthorizeOutcome};
pub use decision::{DecisionActionKind, VerifiedDecision};
pub use error::{ApprovalError, IdentityError};
/// Read-only setup evidence cannot be fabricated or cloned downstream.
///
/// ```compile_fail,E0451
/// fn replace(value: ma_identity::ActivationEvidence) -> ma_identity::ActivationEvidence {
///     ma_identity::ActivationEvidence { ..value }
/// }
/// ```
/// ```compile_fail,E0599
/// fn duplicate(grant: ma_identity::ProvisioningGrant) {
///     let _ = grant.clone();
/// }
/// ```
pub use ma_accounts::ActivationEvidence;
pub use password::{
    AuthenticatedHuman, BootstrapOutcome, BootstrapRequest, DeploymentRoot, PasswordAuthority,
    PasswordExecutor, PasswordJob, DEFAULT_DEPLOYMENT_AUDIENCE, DEFAULT_PASSWORD_WORKERS,
    DEPLOYMENT_AUDIENCE_ENV, DEPLOYMENT_ROOT_ENV, MAX_PASSWORD_WORKERS,
};
pub use persistence::AtomicSettlementStore;
pub use principal::{AgentPrincipal, HumanPrincipal, Principal, RequestContext};
pub use recovery::{RecoveryProof, RecoveryTransition};
pub use repository::{
    PersonalRepositoryResolution, ProvisioningGrant, RepositoryAuthorizationError,
    VerifiedRepositoryBinding,
};
pub use session::{
    progressive_delay_seconds, AuthenticatedSession, IssuedSession, SessionSecret, SessionSummary,
    MAX_ACTIVE_SESSIONS, MAX_PROGRESSIVE_DELAY_SECONDS, SESSION_ABSOLUTE_SECONDS,
    SESSION_IDLE_SECONDS,
};

#[cfg(test)]
mod password_tests;
#[cfg(test)]
mod repository_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
