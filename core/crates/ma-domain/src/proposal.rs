use crate::{
    AuthorizationEvidence, ChallengeId, ContentHash, DomainError, IdempotencyKey, PresentationId,
    PrincipalId, ProposalId, ProposalStateName, ProposalVersion,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalState {
    Pending,
    Approved,
    Rejected,
    Deferred,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionTarget {
    pub content_hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionAction {
    Approve,
    Reject,
    Defer,
    /// Custom OpenCode text is not represented here as an approval. A trusted
    /// proposal-preparation step turns revision input into a new identity/hash.
    Revise(RevisionTarget),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRequest {
    pub expected_version: ProposalVersion,
    pub expected_content_hash: ContentHash,
    pub idempotency_key: IdempotencyKey,
    pub action: DecisionAction,
}

impl DecisionRequest {
    pub fn new(
        expected_version: ProposalVersion,
        expected_content_hash: ContentHash,
        idempotency_key: IdempotencyKey,
        action: DecisionAction,
    ) -> Self {
        Self {
            expected_version,
            expected_content_hash,
            idempotency_key,
            action,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    id: ProposalId,
    version: ProposalVersion,
    content_hash: ContentHash,
    state: ProposalState,
    receipt: Option<DecisionReceipt>,
}

impl Proposal {
    pub fn pending(id: ProposalId, version: ProposalVersion, content_hash: ContentHash) -> Self {
        Self {
            id,
            version,
            content_hash,
            state: ProposalState::Pending,
            receipt: None,
        }
    }

    pub fn id(&self) -> &ProposalId {
        &self.id
    }

    pub fn version(&self) -> ProposalVersion {
        self.version
    }

    pub fn content_hash(&self) -> &ContentHash {
        &self.content_hash
    }

    pub fn state(&self) -> ProposalState {
        self.state
    }

    pub fn decision_receipt(&self) -> Option<&DecisionReceipt> {
        self.receipt.as_ref()
    }

    /// Computes a pure transition plan. It never writes canonical data or
    /// changes `self`; a persistence adapter must commit the returned plan.
    pub fn plan_decision(
        &self,
        request: &DecisionRequest,
        evidence: Option<&AuthorizationEvidence>,
    ) -> Result<TransitionOutcome, DomainError> {
        let evidence = evidence.ok_or(DomainError::AuthorizationRequired)?;

        if let Some(previous) = &self.receipt {
            if previous.idempotency_key == request.idempotency_key {
                return if previous.matches(request, evidence) {
                    Ok(TransitionOutcome::Duplicate(previous.clone()))
                } else {
                    Err(DomainError::IdempotencyConflict)
                };
            }
        }

        if request.expected_version != self.version {
            return Err(DomainError::StaleVersion {
                expected: request.expected_version.get(),
                actual: self.version.get(),
            });
        }
        if request.expected_content_hash != self.content_hash {
            return Err(DomainError::ContentHashMismatch);
        }
        if !evidence.matches_proposal(self) {
            return Err(DomainError::AuthorizationBindingMismatch);
        }
        if evidence.idempotency_key != request.idempotency_key || evidence.action != request.action
        {
            return Err(DomainError::IdempotencyConflict);
        }
        if self.state != ProposalState::Pending {
            return Err(DomainError::AlreadySettled(self.state.into()));
        }

        let (settled_state, successor) = match &request.action {
            DecisionAction::Approve => (ProposalState::Approved, None),
            DecisionAction::Reject => (ProposalState::Rejected, None),
            DecisionAction::Defer => (ProposalState::Deferred, None),
            DecisionAction::Revise(target) => {
                if target.content_hash == self.content_hash {
                    return Err(DomainError::RevisionMustChangeContent);
                }
                let next_version = self.version.next()?;
                (
                    ProposalState::Superseded,
                    Some(Self::pending(
                        self.id.clone(),
                        next_version,
                        target.content_hash.clone(),
                    )),
                )
            }
        };

        let receipt = DecisionReceipt {
            proposal: ProposalVersionRef {
                id: self.id.clone(),
                version: self.version,
                content_hash: self.content_hash.clone(),
            },
            action: request.action.clone(),
            idempotency_key: request.idempotency_key.clone(),
            principal: evidence.principal.clone(),
            presentation: evidence.presentation.clone(),
            challenge: evidence.challenge.clone(),
            resulting_state: settled_state,
            successor: successor.as_ref().map(|proposal| ProposalVersionRef {
                id: proposal.id.clone(),
                version: proposal.version,
                content_hash: proposal.content_hash.clone(),
            }),
        };
        let settled = Self {
            id: self.id.clone(),
            version: self.version,
            content_hash: self.content_hash.clone(),
            state: settled_state,
            receipt: Some(receipt),
        };

        Ok(TransitionOutcome::Applied(DecisionPlan {
            settled_proposal: settled,
            successor,
            authorization: evidence.clone(),
        }))
    }
}

impl AuthorizationEvidence {
    fn matches_proposal(&self, proposal: &Proposal) -> bool {
        self.proposal_id == proposal.id
            && self.version == proposal.version
            && self.content_hash == proposal.content_hash
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalVersionRef {
    pub id: ProposalId,
    pub version: ProposalVersion,
    pub content_hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionReceipt {
    pub proposal: ProposalVersionRef,
    pub action: DecisionAction,
    pub idempotency_key: IdempotencyKey,
    pub principal: PrincipalId,
    pub presentation: PresentationId,
    pub challenge: ChallengeId,
    pub resulting_state: ProposalState,
    pub successor: Option<ProposalVersionRef>,
}

impl DecisionReceipt {
    fn matches(&self, request: &DecisionRequest, evidence: &AuthorizationEvidence) -> bool {
        self.proposal.version == request.expected_version
            && self.proposal.content_hash == request.expected_content_hash
            && self.action == request.action
            && self.principal == evidence.principal
            && self.presentation == evidence.presentation
            && self.challenge == evidence.challenge
            && evidence.proposal_id == self.proposal.id
            && evidence.version == self.proposal.version
            && evidence.content_hash == self.proposal.content_hash
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionPlan {
    /// Resulting proposal state; not proof that the state has been persisted.
    pub settled_proposal: Proposal,
    /// Present only for a revision. The old proposal is superseded and this
    /// successor starts pending at the next version.
    pub successor: Option<Proposal>,
    pub(crate) authorization: AuthorizationEvidence,
}

impl DecisionPlan {
    pub fn authorization(&self) -> &AuthorizationEvidence {
        &self.authorization
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionOutcome {
    Applied(DecisionPlan),
    Duplicate(DecisionReceipt),
}

impl From<ProposalState> for ProposalStateName {
    fn from(value: ProposalState) -> Self {
        match value {
            ProposalState::Pending => Self::Pending,
            ProposalState::Approved => Self::Approved,
            ProposalState::Rejected => Self::Rejected,
            ProposalState::Deferred => Self::Deferred,
            ProposalState::Superseded => Self::Superseded,
        }
    }
}
