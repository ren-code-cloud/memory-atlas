use ma_domain::{
    ChallengeId, ContentHash, DecisionAction, IdempotencyKey, PresentationId, PrincipalId,
    ProposalId, ProposalVersion,
};

use crate::evidence::AuthorizationEvidence;
use crate::principal::HumanPrincipal;

/// Read-only classification of a decision action.
///
/// Consumers can branch on the kind without naming `ma-domain` types. The
/// kind grants no authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionActionKind {
    Approve,
    Reject,
    Defer,
    Revise,
}

/// A decision bound to a verified human identity, proposal version, content,
/// exact action and approval context.
///
/// Private fields, no public constructor, no deserialization and no conversion
/// from untrusted data. Only the trusted kernel in this crate mints it, and
/// consuming crates receive it by value or reference with read accessors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDecision {
    principal: HumanPrincipal,
    proposal_id: ProposalId,
    version: ProposalVersion,
    content_hash: ContentHash,
    action: DecisionAction,
    idempotency_key: IdempotencyKey,
    presentation_id: PresentationId,
    challenge_id: ChallengeId,
    audience: String,
}

impl VerifiedDecision {
    pub(crate) fn minted(evidence: &AuthorizationEvidence) -> Self {
        Self {
            principal: evidence.principal().clone(),
            proposal_id: evidence.proposal_id().clone(),
            version: evidence.version(),
            content_hash: evidence.content_hash().clone(),
            action: evidence.action().clone(),
            idempotency_key: evidence.idempotency_key().clone(),
            presentation_id: evidence.presentation().clone(),
            challenge_id: evidence.challenge().clone(),
            audience: evidence.audience().to_owned(),
        }
    }

    pub fn principal(&self) -> &HumanPrincipal {
        &self.principal
    }

    pub fn principal_id(&self) -> &PrincipalId {
        self.principal.principal_id()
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

    pub fn action(&self) -> &DecisionAction {
        &self.action
    }

    pub fn action_kind(&self) -> DecisionActionKind {
        match self.action {
            DecisionAction::Approve => DecisionActionKind::Approve,
            DecisionAction::Reject => DecisionActionKind::Reject,
            DecisionAction::Defer => DecisionActionKind::Defer,
            DecisionAction::Revise(_) => DecisionActionKind::Revise,
        }
    }

    pub fn is_approval(&self) -> bool {
        self.action_kind() == DecisionActionKind::Approve
    }

    pub fn is_rejection(&self) -> bool {
        self.action_kind() == DecisionActionKind::Reject
    }

    pub fn idempotency_key(&self) -> &IdempotencyKey {
        &self.idempotency_key
    }

    pub fn presentation_id(&self) -> &PresentationId {
        &self.presentation_id
    }

    pub fn challenge_id(&self) -> &ChallengeId {
        &self.challenge_id
    }

    pub fn audience(&self) -> &str {
        &self.audience
    }
}
