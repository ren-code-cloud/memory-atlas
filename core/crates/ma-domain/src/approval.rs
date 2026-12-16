use std::fmt;

use crate::{
    AuthorizationEvidence, ChallengeId, ContentHash, DecisionAction, DecisionPlan, DecisionRequest,
    DomainError, PresentationId, PrincipalId, Proposal, ProposalId, ProposalVersion,
    TransitionOutcome,
};

/// Credentials are supplied by a trusted host integration, never by proposal
/// JSON. Debug output deliberately excludes the credential bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthenticationCredential(Vec<u8>);

impl AuthenticationCredential {
    pub fn from_adapter_input(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Exposes the opaque bytes only to the configured verifier. Never log or
    /// persist this value in plaintext.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl fmt::Debug for AuthenticationCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthenticationCredential([REDACTED])")
    }
}
/// Only a configured trusted adapter may implement this verifier in
/// production. Its returned principal is derived from verified credential
/// state; a request's claimed principal is never passed to this method.
pub trait TrustedPrincipalVerifier {
    type Error;

    fn verify(&self, credential: &AuthenticationCredential) -> Result<PrincipalId, Self::Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrustedApprovalRequest {
    pub request: DecisionRequest,
    pub presentation_id: PresentationId,
    pub challenge_id: ChallengeId,
    pub audience: String,
    /// Untrusted body claim, if a legacy caller supplied one. It is rejected
    /// outright and is never used to establish identity.
    pub claimed_principal: Option<PrincipalId>,
    pub credential: AuthenticationCredential,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurablePresentation {
    pub id: PresentationId,
    pub proposal_id: ProposalId,
    pub version: ProposalVersion,
    pub content_hash: ContentHash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengeStatus {
    Active,
    Consumed,
    Revoked,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableChallenge {
    pub id: ChallengeId,
    pub presentation_id: PresentationId,
    pub proposal_id: ProposalId,
    pub version: ProposalVersion,
    pub content_hash: ContentHash,
    pub principal: PrincipalId,
    pub action: ApprovalAction,
    pub audience: String,
    /// Unix timestamp in seconds. Clock source and skew policy belong to the
    /// application adapter and must be explicit there.
    pub expires_at: u64,
    pub status: ChallengeStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalAction {
    Approve,
    Reject,
    Defer,
    Revise,
}

impl From<&DecisionAction> for ApprovalAction {
    fn from(value: &DecisionAction) -> Self {
        match value {
            DecisionAction::Approve => Self::Approve,
            DecisionAction::Reject => Self::Reject,
            DecisionAction::Defer => Self::Defer,
            DecisionAction::Revise(_) => Self::Revise,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalError {
    VerifierUnavailable,
    VerificationFailed,
    EvidenceUnavailable,
    CallerIdentityClaimRejected,
    PresentationMissing,
    ChallengeMissing,
    Expired,
    BindingMismatch,
    WrongPrincipal,
    WrongAction,
    WrongAudience,
    Replayed,
    Revoked,
    Superseded,
    Domain(DomainError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyLookup {
    NewRequest,
    ExactRetry(crate::PersistedSettlement),
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Authorized(DecisionPlan),
    Duplicate(crate::PersistedSettlement),
}

/// Read-only access to authoritative durable evidence. Implementations must
/// read records from the same authority that will perform settlement.
pub trait ApprovalEvidenceReader {
    type Error;

    fn presentation(&self, id: &PresentationId)
        -> Result<Option<DurablePresentation>, Self::Error>;
    fn challenge(&self, id: &ChallengeId) -> Result<Option<DurableChallenge>, Self::Error>;

    /// Query the durable idempotency ledger after the principal and audience
    /// are verified but before requiring an unconsumed challenge. Implementors
    /// compare the principal and the complete untrusted envelope, including
    /// proposal/version/hash, action, key, presentation, challenge, and audience.
    fn idempotency(
        &self,
        principal: &PrincipalId,
        proposal: &Proposal,
        request: &UntrustedApprovalRequest,
    ) -> Result<IdempotencyLookup, Self::Error>;
}

/// The decision service boundary. No verifier means immediate fail-closed
/// behavior. Evidence reads and planning do not consume a challenge; only the
/// durable transaction below can provide one-use replay protection.
pub struct TrustedApprovalBoundary<V> {
    verifier: Option<V>,
}

impl<V> TrustedApprovalBoundary<V> {
    // Production verifier wiring is intentionally crate-private until the
    // trusted OS-backed authentication adapter exists.
    #[allow(dead_code)]
    pub(crate) fn configured(verifier: V) -> Self {
        Self {
            verifier: Some(verifier),
        }
    }

    pub fn unavailable() -> Self {
        Self { verifier: None }
    }

    pub fn authorize<R: ApprovalEvidenceReader>(
        &self,
        proposal: &Proposal,
        untrusted: &UntrustedApprovalRequest,
        audience: &str,
        now: u64,
        evidence: &R,
    ) -> Result<ApprovalOutcome, ApprovalError>
    where
        V: TrustedPrincipalVerifier,
    {
        let verifier = self
            .verifier
            .as_ref()
            .ok_or(ApprovalError::VerifierUnavailable)?;
        if untrusted.claimed_principal.is_some() {
            return Err(ApprovalError::CallerIdentityClaimRejected);
        }
        let principal = verifier
            .verify(&untrusted.credential)
            .map_err(|_| ApprovalError::VerificationFailed)?;
        if untrusted.audience != audience {
            return Err(ApprovalError::WrongAudience);
        }

        match evidence
            .idempotency(&principal, proposal, untrusted)
            .map_err(|_| ApprovalError::EvidenceUnavailable)?
        {
            IdempotencyLookup::NewRequest => {}
            IdempotencyLookup::ExactRetry(result) => {
                return Ok(ApprovalOutcome::Duplicate(result));
            }
            IdempotencyLookup::Conflict => {
                return Err(ApprovalError::Domain(DomainError::IdempotencyConflict));
            }
        }

        let presentation = evidence
            .presentation(&untrusted.presentation_id)
            .map_err(|_| ApprovalError::EvidenceUnavailable)?
            .ok_or(ApprovalError::PresentationMissing)?;
        let challenge = evidence
            .challenge(&untrusted.challenge_id)
            .map_err(|_| ApprovalError::EvidenceUnavailable)?
            .ok_or(ApprovalError::ChallengeMissing)?;

        match challenge.status {
            ChallengeStatus::Active => {}
            ChallengeStatus::Consumed => return Err(ApprovalError::Replayed),
            ChallengeStatus::Revoked => return Err(ApprovalError::Revoked),
            ChallengeStatus::Superseded => return Err(ApprovalError::Superseded),
        }
        if now >= challenge.expires_at {
            return Err(ApprovalError::Expired);
        }
        if challenge.principal != principal {
            return Err(ApprovalError::WrongPrincipal);
        }
        if challenge.audience != audience || untrusted.audience != audience {
            return Err(ApprovalError::WrongAudience);
        }
        if challenge.action != ApprovalAction::from(&untrusted.request.action) {
            return Err(ApprovalError::WrongAction);
        }
        let binding_matches = challenge.id == untrusted.challenge_id
            && challenge.presentation_id == untrusted.presentation_id
            && presentation.id == challenge.presentation_id
            && presentation.proposal_id == proposal.id().clone()
            && presentation.version == proposal.version()
            && presentation.content_hash == *proposal.content_hash()
            && challenge.proposal_id == proposal.id().clone()
            && challenge.version == proposal.version()
            && challenge.content_hash == *proposal.content_hash()
            && untrusted.request.expected_version == proposal.version()
            && untrusted.request.expected_content_hash == *proposal.content_hash();
        if !binding_matches {
            return Err(ApprovalError::BindingMismatch);
        }

        let authorization = AuthorizationEvidence::from_verified_boundary(
            principal,
            presentation.id,
            challenge.id,
            proposal.id().clone(),
            proposal.version(),
            proposal.content_hash().clone(),
            audience.to_owned(),
            untrusted.request.action.clone(),
            untrusted.request.idempotency_key.clone(),
        );
        match proposal.plan_decision(&untrusted.request, Some(&authorization)) {
            Ok(TransitionOutcome::Applied(plan)) => Ok(ApprovalOutcome::Authorized(plan)),
            Ok(TransitionOutcome::Duplicate(_)) => {
                Err(ApprovalError::Domain(DomainError::IdempotencyConflict))
            }
            Err(error) => Err(ApprovalError::Domain(error)),
        }
    }
}
