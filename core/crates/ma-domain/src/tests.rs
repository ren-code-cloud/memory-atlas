use crate::{
    ContentHash, DecisionAction, DecisionRequest, DomainError, IdempotencyKey, Proposal,
    ProposalId, ProposalState, ProposalVersion, RevisionTarget, TransitionOutcome,
};

fn proposal_id(ch: char) -> ProposalId {
    ProposalId::new(ch.to_string().repeat(64)).unwrap()
}

fn content_hash(ch: char) -> ContentHash {
    ContentHash::new(ch.to_string().repeat(64)).unwrap()
}

fn version(n: u32) -> ProposalVersion {
    ProposalVersion::new(n).unwrap()
}

fn key(value: &str) -> IdempotencyKey {
    IdempotencyKey::new(value).unwrap()
}

fn pending() -> Proposal {
    Proposal::pending(proposal_id('a'), version(1), content_hash('b'))
}

fn request(proposal: &Proposal, action: DecisionAction, request_key: &str) -> DecisionRequest {
    DecisionRequest::new(
        proposal.version(),
        proposal.content_hash().clone(),
        key(request_key),
        action,
    )
}

fn apply(proposal: &Proposal, action: DecisionAction, request_key: &str) -> crate::DecisionPlan {
    let request = request(proposal, action, request_key);
    match proposal.plan_decision(&request).unwrap() {
        TransitionOutcome::Applied(plan) => plan,
        TransitionOutcome::Duplicate(_) => panic!("first request must create a plan"),
    }
}

#[test]
fn approve_reject_and_defer_are_valid_pending_transitions() {
    for (action, expected) in [
        (DecisionAction::Approve, ProposalState::Approved),
        (DecisionAction::Reject, ProposalState::Rejected),
        (DecisionAction::Defer, ProposalState::Deferred),
    ] {
        let original = pending();
        let plan = apply(&original, action, "request-01");
        assert_eq!(plan.settled_proposal.state(), expected);
        assert!(plan.successor.is_none());
        assert_eq!(original.state(), ProposalState::Pending);
    }
}

#[test]
fn revision_supersedes_old_version_and_creates_new_pending_identity() {
    let original = pending();
    let revision = DecisionAction::Revise(RevisionTarget {
        content_hash: content_hash('d'),
    });
    let plan = apply(&original, revision, "request-revise");

    assert_eq!(original.state(), ProposalState::Pending);
    assert_eq!(plan.settled_proposal.state(), ProposalState::Superseded);
    let next = plan.successor.unwrap();
    assert_eq!(next.state(), ProposalState::Pending);
    assert_eq!(next.id(), original.id());
    assert_eq!(next.version(), version(2));
    assert_eq!(next.content_hash(), &content_hash('d'));
    assert_eq!(
        plan.settled_proposal
            .decision_receipt()
            .unwrap()
            .resulting_state,
        ProposalState::Superseded
    );
}

#[test]
fn revision_must_create_a_different_content_hash() {
    let original = pending();
    let same_hash = DecisionAction::Revise(RevisionTarget {
        content_hash: original.content_hash().clone(),
    });

    let req = request(&original, same_hash, "request-revise");
    assert_eq!(
        original.plan_decision(&req),
        Err(DomainError::RevisionMustChangeContent)
    );
}

#[test]
fn stale_version_is_rejected() {
    let proposal = pending();
    let req = DecisionRequest::new(
        version(2),
        proposal.content_hash().clone(),
        key("stale-version"),
        DecisionAction::Approve,
    );
    assert_eq!(
        proposal.plan_decision(&req),
        Err(DomainError::StaleVersion {
            expected: 2,
            actual: 1
        })
    );
}

#[test]
fn mismatched_content_hash_is_rejected() {
    let proposal = pending();
    let req = DecisionRequest::new(
        proposal.version(),
        content_hash('e'),
        key("wrong-hash"),
        DecisionAction::Approve,
    );
    assert_eq!(
        proposal.plan_decision(&req),
        Err(DomainError::ContentHashMismatch)
    );
}

#[test]
fn version_overflow_is_protected() {
    let proposal = Proposal::pending(
        proposal_id('a'),
        ProposalVersion::new(u32::MAX).unwrap(),
        content_hash('b'),
    );
    let request = DecisionRequest::new(
        proposal.version(),
        proposal.content_hash().clone(),
        key("overflow"),
        DecisionAction::Revise(RevisionTarget {
            content_hash: content_hash('c'),
        }),
    );
    assert_eq!(
        proposal.plan_decision(&request),
        Err(DomainError::VersionExhausted)
    );
}

#[test]
fn malformed_presentation_identity_is_rejected() {
    assert_eq!(
        crate::PresentationId::new(""),
        Err(DomainError::InvalidIdentifier(
            crate::IdentifierKind::PresentationId
        ))
    );
}

#[test]
fn exact_retry_with_same_key_is_distinguished_as_duplicate() {
    let proposal = pending();
    let req = request(&proposal, DecisionAction::Approve, "same-request");
    let plan = match proposal.plan_decision(&req).unwrap() {
        TransitionOutcome::Applied(plan) => plan,
        TransitionOutcome::Duplicate(_) => panic!("first request must apply"),
    };
    let retry = plan.settled_proposal.plan_decision(&req).unwrap();

    assert!(matches!(retry, TransitionOutcome::Duplicate(_)));
}

#[test]
fn same_idempotency_key_with_changed_action_is_conflict() {
    let proposal = pending();
    let first = request(&proposal, DecisionAction::Approve, "reused-key");
    let plan = match proposal.plan_decision(&first).unwrap() {
        TransitionOutcome::Applied(plan) => plan,
        TransitionOutcome::Duplicate(_) => panic!("first request must apply"),
    };
    let changed = request(&proposal, DecisionAction::Reject, "reused-key");

    assert_eq!(
        plan.settled_proposal.plan_decision(&changed),
        Err(DomainError::IdempotencyConflict)
    );
}

#[test]
fn opposing_decision_cannot_overwrite_settled_decision() {
    let proposal = pending();
    let plan = apply(&proposal, DecisionAction::Approve, "approve-first");
    let opposing = request(&proposal, DecisionAction::Reject, "reject-later");

    assert_eq!(
        plan.settled_proposal.plan_decision(&opposing),
        Err(DomainError::AlreadySettled(
            crate::error::ProposalStateName::Approved
        ))
    );
}

#[test]
fn every_terminal_state_rejects_new_decisions() {
    let initial = pending();
    let terminal_plans = [
        apply(&initial, DecisionAction::Approve, "term-approve"),
        apply(&initial, DecisionAction::Reject, "term-reject"),
        apply(&initial, DecisionAction::Defer, "term-defer"),
        apply(
            &initial,
            DecisionAction::Revise(RevisionTarget {
                content_hash: content_hash('d'),
            }),
            "term-revise",
        ),
    ];
    let actions = [
        DecisionAction::Approve,
        DecisionAction::Reject,
        DecisionAction::Defer,
        DecisionAction::Revise(RevisionTarget {
            content_hash: content_hash('f'),
        }),
    ];

    for (i, plan) in terminal_plans.iter().enumerate() {
        for (j, action) in actions.iter().enumerate() {
            let req = request(&initial, action.clone(), &format!("new-{i}-{j}"));
            assert_eq!(
                plan.settled_proposal.plan_decision(&req),
                Err(DomainError::AlreadySettled(
                    plan.settled_proposal.state().into()
                ))
            );
        }
    }
}

#[test]
fn repeated_inputs_produce_identical_plans() {
    let proposal = pending();
    let req = request(&proposal, DecisionAction::Approve, "deterministic");
    let first = proposal.plan_decision(&req).unwrap();
    let second = proposal.plan_decision(&req).unwrap();
    assert_eq!(first, second);
}

#[test]
fn invalid_ids_hashes_versions_and_idempotency_keys_are_rejected() {
    assert_eq!(
        ProposalId::new(""),
        Err(DomainError::InvalidIdentifier(
            crate::IdentifierKind::ProposalId
        ))
    );
    assert_eq!(
        ContentHash::new("g".repeat(64)),
        Err(DomainError::InvalidIdentifier(
            crate::IdentifierKind::ContentHash
        ))
    );
    assert_eq!(ProposalVersion::new(0), Err(DomainError::InvalidVersion));
    assert_eq!(
        IdempotencyKey::new(""),
        Err(DomainError::InvalidIdentifier(
            crate::IdentifierKind::IdempotencyKey
        ))
    );
    assert!(IdempotencyKey::new("k".repeat(129)).is_err());
}

#[test]
fn domain_plan_is_not_a_persistence_confirmation() {
    let proposal = pending();
    let plan = apply(&proposal, DecisionAction::Approve, "not-committed");

    assert_eq!(plan.settled_proposal.state(), ProposalState::Approved);
    assert_eq!(proposal.state(), ProposalState::Pending);
    // There is no database adapter in this crate. An approved transition plan
    // is an intent only and cannot itself create a canonical memory.
}

#[test]
fn persistence_errors_keep_concurrency_failures_typed() {
    use crate::{ApprovalAuthorizationFailure, PersistenceConflict, PersistenceError};

    assert_eq!(
        PersistenceError::<()>::Conflict(PersistenceConflict::ProposalAlreadySettled),
        PersistenceError::Conflict(PersistenceConflict::ProposalAlreadySettled)
    );
    assert_eq!(
        PersistenceError::<()>::Authorization(ApprovalAuthorizationFailure::InvalidEvidence),
        PersistenceError::Authorization(ApprovalAuthorizationFailure::InvalidEvidence)
    );
    assert_eq!(
        PersistenceError::<()>::StaleVersion {
            expected: 1,
            actual: 2
        },
        PersistenceError::StaleVersion {
            expected: 1,
            actual: 2
        }
    );
    assert_eq!(
        PersistenceError::<()>::ReplayedChallenge,
        PersistenceError::ReplayedChallenge
    );
    assert_eq!(
        PersistenceError::<()>::IdempotencyMismatch,
        PersistenceError::IdempotencyMismatch
    );
    assert_eq!(
        PersistenceError::Infrastructure("database unavailable"),
        PersistenceError::Infrastructure("database unavailable")
    );
}
