use crate::{
    ChallengeId, ContentHash, DecisionAction, IdempotencyKey, PresentationId, PrincipalId,
    ProposalId, ProposalVersion,
};

/// A binding envelope minted only inside this crate after a future trusted
/// authorization adapter verifies the principal, durable presentation, and
/// one-use challenge. The type itself is not cryptographic proof and this
/// crate currently has no authentication adapter. External callers cannot
/// construct it; until that adapter exists, approval fails closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationEvidence {
    pub(crate) principal: PrincipalId,
    pub(crate) presentation: PresentationId,
    pub(crate) challenge: ChallengeId,
    pub(crate) proposal_id: ProposalId,
    pub(crate) version: ProposalVersion,
    pub(crate) content_hash: ContentHash,
    pub(crate) audience: String,
    pub(crate) action: DecisionAction,
    pub(crate) idempotency_key: IdempotencyKey,
}

impl AuthorizationEvidence {
    /// Test fixture constructor. Production code has no way to mint this
    /// envelope until a trusted authentication adapter is implemented.
    pub(crate) fn from_verified_boundary(
        principal: PrincipalId,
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

    pub fn principal(&self) -> &PrincipalId {
        &self.principal
    }

    pub fn presentation(&self) -> &PresentationId {
        &self.presentation
    }

    pub fn challenge(&self) -> &ChallengeId {
        &self.challenge
    }

    pub fn proposal_id(&self) -> &ProposalId {
        &self.proposal_id
    }
    pub fn version(&self) -> ProposalVersion {
        self.version
    }
    pub fn content_hash(&self) -> &ContentHash {
        &self.content_hash
    }
    pub fn audience(&self) -> &str {
        &self.audience
    }
    pub fn action(&self) -> &DecisionAction {
        &self.action
    }
    pub fn idempotency_key(&self) -> &IdempotencyKey {
        &self.idempotency_key
    }
}
