use ma_domain::{ContentHash, DecisionAction, PrincipalId, ProposalId, ProposalVersion};

/// Recovery transitions a restricted proof may authorize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryTransition {
    CompleteCommittedPublication,
    CompleteCommittedActivation,
}

/// Restricted proof bound to one independently verified committed operation.
///
/// Private fields and no public constructor. It is not a general
/// authorization token and cannot authorize a new decision. Independent
/// verification is a later approved specification. This type records the
/// intended binding without pretending that a verifier exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryProof {
    repository_identity: String,
    operation_id: String,
    decision_id: String,
    principal: PrincipalId,
    proposal_id: ProposalId,
    proposal_version: ProposalVersion,
    content_hash: ContentHash,
    action: DecisionAction,
    memory_id: String,
    transition: RecoveryTransition,
}

impl RecoveryProof {
    pub fn repository_identity(&self) -> &str {
        &self.repository_identity
    }

    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    pub fn decision_id(&self) -> &str {
        &self.decision_id
    }

    pub fn principal(&self) -> &PrincipalId {
        &self.principal
    }

    pub fn proposal_id(&self) -> &ProposalId {
        &self.proposal_id
    }

    pub fn proposal_version(&self) -> ProposalVersion {
        self.proposal_version
    }

    pub fn content_hash(&self) -> &ContentHash {
        &self.content_hash
    }

    pub fn action(&self) -> &DecisionAction {
        &self.action
    }

    pub fn memory_id(&self) -> &str {
        &self.memory_id
    }

    pub fn transition(&self) -> RecoveryTransition {
        self.transition
    }
}
