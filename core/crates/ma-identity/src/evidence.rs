use std::fmt;

use ma_domain::{
    ChallengeId, ContentHash, DecisionAction, IdempotencyKey, PersistedSettlement, PresentationId,
    ProposalId, ProposalVersion,
};

use crate::principal::HumanPrincipal;

/// Opaque transport credential. Debug output never includes its bytes.
pub(crate) struct AuthenticationCredential(Vec<u8>);

impl AuthenticationCredential {
    pub(crate) fn from_input(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }

    // The production verifier that consumes credential bytes lands in
    // MA-IMP-03. Crate-local tests exercise the accessor today.
    #[allow(dead_code)]
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for AuthenticationCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AuthenticationCredential([REDACTED])")
    }
}

/// Durable presentation record. Inert data loaded by the authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DurablePresentation {
    pub(crate) id: PresentationId,
    pub(crate) proposal_id: ProposalId,
    pub(crate) version: ProposalVersion,
    pub(crate) content_hash: ContentHash,
}

// Constructed by the durable evidence loader in MA-IMP-03. The authority
// already matches every variant.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChallengeStatus {
    Active,
    Consumed,
    Revoked,
    Superseded,
}

/// Durable challenge record. Inert data loaded by the authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DurableChallenge {
    pub(crate) id: ChallengeId,
    pub(crate) presentation_id: PresentationId,
    pub(crate) proposal_id: ProposalId,
    pub(crate) version: ProposalVersion,
    pub(crate) content_hash: ContentHash,
    pub(crate) principal: ma_domain::PrincipalId,
    pub(crate) action: ApprovalAction,
    pub(crate) audience: String,
    /// Unix timestamp in seconds. Clock policy belongs to the caller.
    pub(crate) expires_at: u64,
    pub(crate) status: ChallengeStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalAction {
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

/// Result of the durable idempotency lookup.
///
/// Constructed by the durable ledger loader in MA-IMP-03. The authority
/// already matches every variant.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IdempotencyLookup {
    NewRequest,
    ExactRetry(PersistedSettlement),
    Conflict,
}

/// Crate-private authorization binding.
///
/// Never re-exported. Downstream code cannot name this type. It records what
/// the trusted kernel verified and is consumed immediately by
/// [`crate::VerifiedDecision`] minting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthorizationEvidence {
    principal: HumanPrincipal,
    presentation: PresentationId,
    challenge: ChallengeId,
    proposal_id: ProposalId,
    version: ProposalVersion,
    content_hash: ContentHash,
    audience: String,
    action: DecisionAction,
    idempotency_key: IdempotencyKey,
}

impl AuthorizationEvidence {
    pub(crate) fn from_verified_boundary(
        principal: HumanPrincipal,
        presentation: PresentationId,
        challenge: ChallengeId,
        proposal_id: ProposalId,
        version: ProposalVersion,
        content_hash: ContentHash,
        audience: String,
        action: DecisionAction,
        idempotency_key: IdempotencyKey,
    ) -> Self {
        Self {
            principal,
            presentation,
            challenge,
            proposal_id,
            version,
            content_hash,
            audience,
            action,
            idempotency_key,
        }
    }

    pub(crate) fn principal(&self) -> &HumanPrincipal {
        &self.principal
    }

    pub(crate) fn presentation(&self) -> &PresentationId {
        &self.presentation
    }

    pub(crate) fn challenge(&self) -> &ChallengeId {
        &self.challenge
    }

    pub(crate) fn proposal_id(&self) -> &ProposalId {
        &self.proposal_id
    }

    pub(crate) fn version(&self) -> ProposalVersion {
        self.version
    }

    pub(crate) fn content_hash(&self) -> &ContentHash {
        &self.content_hash
    }

    pub(crate) fn audience(&self) -> &str {
        &self.audience
    }

    pub(crate) fn action(&self) -> &DecisionAction {
        &self.action
    }

    pub(crate) fn idempotency_key(&self) -> &IdempotencyKey {
        &self.idempotency_key
    }
}
