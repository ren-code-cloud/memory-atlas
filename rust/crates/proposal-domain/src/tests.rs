use crate::{
    ApprovalAction, ApprovalError, ApprovalEvidenceReader, ApprovalOutcome,
    AuthenticationCredential, AuthorizationEvidence, ChallengeId, ChallengeStatus, ContentHash,
    DecisionAction, DecisionRequest, DomainError, DurableChallenge, DurablePresentation,
    IdempotencyKey, IdempotencyLookup, PresentationId, PrincipalId, Proposal, ProposalId,
    ProposalState, ProposalVersion, RevisionTarget, TransitionOutcome, TrustedApprovalBoundary,
    TrustedPrincipalVerifier, UntrustedApprovalRequest,
};

struct TestVerifier;

impl TrustedPrincipalVerifier for TestVerifier {
    type Error = ();

    fn verify(&self, credential: &AuthenticationCredential) -> Result<PrincipalId, Self::Error> {
        match credential.as_bytes() {
            b"trusted-test-credential" => Ok(PrincipalId::new("verified-test-user").unwrap()),
            _ => Err(()),
        }
    }
}

struct TestEvidence {
    presentation: Option<DurablePresentation>,
    challenge: Option<DurableChallenge>,
    idempotency: IdempotencyLookup,
}

impl ApprovalEvidenceReader for TestEvidence {
    type Error = ();

    fn presentation(
        &self,
        id: &PresentationId,
    ) -> Result<Option<DurablePresentation>, Self::Error> {
        Ok(self.presentation.clone().filter(|record| &record.id == id))
    }

    fn challenge(&self, id: &ChallengeId) -> Result<Option<DurableChallenge>, Self::Error> {
        Ok(self.challenge.clone().filter(|record| &record.id == id))
    }

    fn idempotency(
        &self,
        _principal: &PrincipalId,
        _proposal: &Proposal,
        _request: &UntrustedApprovalRequest,
    ) -> Result<IdempotencyLookup, Self::Error> {
        Ok(self.idempotency.clone())
    }
}

fn boundary_fixture() -> (Proposal, UntrustedApprovalRequest, TestEvidence) {
    let proposal = pending();
    let presentation_id = PresentationId::new("presentation-01").unwrap();
    let challenge_id = ChallengeId::new("challenge-01").unwrap();
    let request = UntrustedApprovalRequest {
        request: request(&proposal, DecisionAction::Approve, "boundary-idempotency"),
        presentation_id: presentation_id.clone(),
        challenge_id: challenge_id.clone(),
        audience: "memory-atlas-local-ui".into(),
        claimed_principal: None,
        credential: AuthenticationCredential::from_adapter_input(
            b"trusted-test-credential".to_vec(),
        ),
    };
    let evidence = TestEvidence {
        idempotency: IdempotencyLookup::NewRequest,
        presentation: Some(DurablePresentation {
            id: presentation_id.clone(),
            proposal_id: proposal.id().clone(),
            version: proposal.version(),
            content_hash: proposal.content_hash().clone(),
        }),
        challenge: Some(DurableChallenge {
            id: challenge_id,
            presentation_id,
            proposal_id: proposal.id().clone(),
            version: proposal.version(),
            content_hash: proposal.content_hash().clone(),
            principal: PrincipalId::new("verified-test-user").unwrap(),
            action: ApprovalAction::Approve,
            audience: "memory-atlas-local-ui".into(),
            expires_at: 100,
            status: ChallengeStatus::Active,
        }),
    };
    (proposal, request, evidence)
}

fn authorize(
    proposal: &Proposal,
    request: &UntrustedApprovalRequest,
    evidence: &TestEvidence,
) -> Result<crate::DecisionPlan, ApprovalError> {
    match TrustedApprovalBoundary::configured(TestVerifier).authorize(
        proposal,
        request,
        "memory-atlas-local-ui",
        50,
        evidence,
    )? {
        ApprovalOutcome::Authorized(plan) => Ok(plan),
        ApprovalOutcome::Duplicate(_) => panic!("fixture unexpectedly returned a persisted retry"),
    }
}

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

fn evidence_for(proposal: &Proposal, request: &DecisionRequest) -> AuthorizationEvidence {
    AuthorizationEvidence::from_verified_boundary(
        PrincipalId::new("local-user-test").unwrap(),
        PresentationId::new("presentation-test").unwrap(),
        ChallengeId::new("challenge-test").unwrap(),
        proposal.id().clone(),
        proposal.version(),
        proposal.content_hash().clone(),
        "memory-atlas-local-ui".into(),
        request.action.clone(),
        request.idempotency_key.clone(),
    )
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
    match proposal
        .plan_decision(&request, Some(&evidence_for(proposal, &request)))
        .unwrap()
    {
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
        original.plan_decision(&req, Some(&evidence_for(&original, &req))),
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
        proposal.plan_decision(&req, Some(&evidence_for(&proposal, &req))),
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
        proposal.plan_decision(&req, Some(&evidence_for(&proposal, &req))),
        Err(DomainError::ContentHashMismatch)
    );
}

#[test]
fn missing_authorization_evidence_fails_closed() {
    let proposal = pending();
    let req = request(&proposal, DecisionAction::Approve, "no-evidence");
    assert_eq!(
        proposal.plan_decision(&req, None),
        Err(DomainError::AuthorizationRequired)
    );
}

#[test]
fn malformed_presentation_identity_is_rejected() {
    assert_eq!(
        PresentationId::new(""),
        Err(DomainError::InvalidIdentifier(
            crate::IdentifierKind::PresentationId
        ))
    );
}

#[test]
fn evidence_bound_to_another_version_or_content_is_rejected() {
    let proposal = pending();
    let wrong = AuthorizationEvidence::from_verified_boundary(
        PrincipalId::new("local-user-test").unwrap(),
        PresentationId::new("presentation-test").unwrap(),
        ChallengeId::new("challenge-test").unwrap(),
        proposal.id().clone(),
        version(2),
        proposal.content_hash().clone(),
        "memory-atlas-local-ui".into(),
        DecisionAction::Approve,
        key("wrong-evidence-binding"),
    );
    let req = request(&proposal, DecisionAction::Approve, "wrong-evidence-binding");
    assert_eq!(
        proposal.plan_decision(&req, Some(&wrong)),
        Err(DomainError::AuthorizationBindingMismatch)
    );
}

#[test]
fn exact_retry_with_same_key_is_distinguished_as_duplicate() {
    let proposal = pending();
    let req = request(&proposal, DecisionAction::Approve, "same-request");
    let proof = evidence_for(&proposal, &req);
    let plan = match proposal.plan_decision(&req, Some(&proof)).unwrap() {
        TransitionOutcome::Applied(plan) => plan,
        TransitionOutcome::Duplicate(_) => panic!("first request must apply"),
    };
    let retry = plan
        .settled_proposal
        .plan_decision(&req, Some(&proof))
        .unwrap();

    assert!(matches!(retry, TransitionOutcome::Duplicate(_)));
}

#[test]
fn same_idempotency_key_with_changed_action_is_conflict() {
    let proposal = pending();
    let first = request(&proposal, DecisionAction::Approve, "reused-key");
    let proof = evidence_for(&proposal, &first);
    let plan = match proposal.plan_decision(&first, Some(&proof)).unwrap() {
        TransitionOutcome::Applied(plan) => plan,
        TransitionOutcome::Duplicate(_) => panic!("first request must apply"),
    };
    let changed = request(&proposal, DecisionAction::Reject, "reused-key");

    assert_eq!(
        plan.settled_proposal.plan_decision(&changed, Some(&proof)),
        Err(DomainError::IdempotencyConflict)
    );
}

#[test]
fn opposing_decision_cannot_overwrite_settled_decision() {
    let proposal = pending();
    let plan = apply(&proposal, DecisionAction::Approve, "approve-first");
    let opposing = request(&proposal, DecisionAction::Reject, "reject-later");
    let proof = evidence_for(&proposal, &opposing);

    assert_eq!(
        plan.settled_proposal.plan_decision(&opposing, Some(&proof)),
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
                plan.settled_proposal
                    .plan_decision(&req, Some(&evidence_for(&initial, &req))),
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
    let proof = evidence_for(&proposal, &req);
    let first = proposal.plan_decision(&req, Some(&proof)).unwrap();
    let second = proposal.plan_decision(&req, Some(&proof)).unwrap();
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
fn trusted_boundary_accepts_exact_durable_binding() {
    let (proposal, request, evidence) = boundary_fixture();
    let plan = authorize(&proposal, &request, &evidence).unwrap();
    assert_eq!(
        plan.authorization().principal().as_str(),
        "verified-test-user"
    );
    assert_eq!(plan.authorization().challenge().as_str(), "challenge-01");
    assert_eq!(
        plan.authorization().proposal_id(),
        plan.settled_proposal.id()
    );
    assert_eq!(plan.authorization().version(), version(1));
    assert_eq!(plan.authorization().content_hash(), &content_hash('b'));
    assert_eq!(plan.authorization().audience(), "memory-atlas-local-ui");
    assert_eq!(plan.authorization().action(), &DecisionAction::Approve);
    assert_eq!(
        plan.authorization().idempotency_key().as_str(),
        "boundary-idempotency"
    );
    assert_eq!(plan.settled_proposal.state(), ProposalState::Approved);
}

#[test]
fn persistence_errors_keep_security_and_concurrency_failures_typed() {
    use crate::{ApprovalAuthorizationFailure, PersistenceConflict, PersistenceError};

    assert_eq!(
        PersistenceError::<()>::Conflict(PersistenceConflict::ProposalAlreadySettled),
        PersistenceError::Conflict(PersistenceConflict::ProposalAlreadySettled)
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
        PersistenceError::<()>::Authorization(ApprovalAuthorizationFailure::InvalidEvidence),
        PersistenceError::Authorization(ApprovalAuthorizationFailure::InvalidEvidence)
    );
    assert_eq!(
        PersistenceError::Infrastructure("database unavailable"),
        PersistenceError::Infrastructure("database unavailable")
    );
}

#[test]
fn missing_verifier_and_untrusted_credential_fail_closed() {
    let (proposal, request, evidence) = boundary_fixture();
    assert_eq!(
        TrustedApprovalBoundary::<TestVerifier>::unavailable().authorize(
            &proposal,
            &request,
            "memory-atlas-local-ui",
            50,
            &evidence,
        ),
        Err(ApprovalError::VerifierUnavailable)
    );

    let mut forged = request.clone();
    forged.credential = AuthenticationCredential::from_adapter_input(b"forged".to_vec());
    assert_eq!(
        authorize(&proposal, &forged, &evidence),
        Err(ApprovalError::VerificationFailed)
    );
    let mut missing = request.clone();
    missing.credential = AuthenticationCredential::from_adapter_input(Vec::new());
    assert_eq!(
        authorize(&proposal, &missing, &evidence),
        Err(ApprovalError::VerificationFailed)
    );
}

#[test]
fn body_claimed_human_identity_is_never_authority() {
    let (proposal, mut request, evidence) = boundary_fixture();
    request.claimed_principal = Some(PrincipalId::new("verified-test-user").unwrap());
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::CallerIdentityClaimRejected)
    );
}

#[test]
fn missing_presentation_or_challenge_is_rejected() {
    let (proposal, request, mut evidence) = boundary_fixture();
    evidence.presentation = None;
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::PresentationMissing)
    );
    let (_, request, mut evidence) = boundary_fixture();
    evidence.challenge = None;
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::ChallengeMissing)
    );
}

#[test]
fn binding_mismatches_are_rejected() {
    let (proposal, request, mut evidence) = boundary_fixture();
    evidence.challenge.as_mut().unwrap().content_hash = content_hash('e');
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::BindingMismatch)
    );

    let (original, request, evidence) = boundary_fixture();
    let superseding_version =
        Proposal::pending(original.id().clone(), version(2), content_hash('d'));
    assert_eq!(
        authorize(&superseding_version, &request, &evidence),
        Err(ApprovalError::BindingMismatch)
    );

    let (proposal, mut request, evidence) = boundary_fixture();
    request.request.expected_version = version(2);
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::BindingMismatch)
    );
}

#[test]
fn expired_wrong_principal_action_and_audience_are_rejected() {
    let (proposal, request, mut evidence) = boundary_fixture();
    assert_eq!(
        TrustedApprovalBoundary::configured(TestVerifier).authorize(
            &proposal,
            &request,
            "memory-atlas-local-ui",
            100,
            &evidence,
        ),
        Err(ApprovalError::Expired)
    );

    evidence.challenge.as_mut().unwrap().principal = PrincipalId::new("other-user").unwrap();
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::WrongPrincipal)
    );

    let (proposal, request, mut evidence) = boundary_fixture();
    evidence.challenge.as_mut().unwrap().action = ApprovalAction::Reject;
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::WrongAction)
    );

    let (proposal, mut request, evidence) = boundary_fixture();
    request.audience = "another-client".into();
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::WrongAudience)
    );
}

#[test]
fn consumed_revoked_and_superseded_challenges_are_rejected() {
    for (status, expected) in [
        (ChallengeStatus::Consumed, ApprovalError::Replayed),
        (ChallengeStatus::Revoked, ApprovalError::Revoked),
        (ChallengeStatus::Superseded, ApprovalError::Superseded),
    ] {
        let (proposal, request, mut evidence) = boundary_fixture();
        evidence.challenge.as_mut().unwrap().status = status;
        assert_eq!(authorize(&proposal, &request, &evidence), Err(expected));
    }
}

#[test]
fn revision_input_requires_revision_challenge_and_never_approves() {
    let (proposal, mut request, evidence) = boundary_fixture();
    request.request.action = DecisionAction::Revise(RevisionTarget {
        content_hash: content_hash('c'),
    });
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::WrongAction)
    );
}

#[test]
fn repeated_authorization_is_deterministic_but_requires_atomic_store_for_replay_protection() {
    let (proposal, request, evidence) = boundary_fixture();
    let first = authorize(&proposal, &request, &evidence).unwrap();
    let repeated = authorize(&proposal, &request, &evidence).unwrap();
    assert_eq!(first, repeated);
    // The fake evidence reader remains Active on purpose: this demonstrates
    // that only a durable atomic store can consume a challenge across calls.
}

#[test]
fn exact_retry_uses_durable_idempotency_result_before_consumed_challenge_check() {
    let (proposal, request, mut evidence) = boundary_fixture();
    evidence.challenge.as_mut().unwrap().status = ChallengeStatus::Consumed;
    evidence.idempotency = IdempotencyLookup::ExactRetry(crate::PersistedSettlement {
        decision_id: "decision-01".into(),
        canonical_memory_id: Some("memory-01".into()),
    });
    assert_eq!(
        TrustedApprovalBoundary::configured(TestVerifier).authorize(
            &proposal,
            &request,
            "memory-atlas-local-ui",
            50,
            &evidence,
        ),
        Ok(ApprovalOutcome::Duplicate(crate::PersistedSettlement {
            decision_id: "decision-01".into(),
            canonical_memory_id: Some("memory-01".into()),
        }))
    );
}

#[test]
fn exact_retry_does_not_bypass_audience_binding() {
    let (proposal, mut request, mut evidence) = boundary_fixture();
    evidence.challenge.as_mut().unwrap().status = ChallengeStatus::Consumed;
    evidence.idempotency = IdempotencyLookup::ExactRetry(crate::PersistedSettlement {
        decision_id: "decision-01".into(),
        canonical_memory_id: Some("memory-01".into()),
    });
    request.audience = "wrong-audience".into();
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::WrongAudience)
    );
}

#[test]
fn changed_request_with_existing_idempotency_key_is_rejected() {
    let (proposal, request, mut evidence) = boundary_fixture();
    evidence.idempotency = IdempotencyLookup::Conflict;
    assert_eq!(
        authorize(&proposal, &request, &evidence),
        Err(ApprovalError::Domain(DomainError::IdempotencyConflict))
    );
}

#[test]
fn credential_debug_output_redacts_bytes() {
    let credential = AuthenticationCredential::from_adapter_input(b"secret-test-value".to_vec());
    assert_eq!(
        format!("{credential:?}"),
        "AuthenticationCredential([REDACTED])"
    );
    assert!(!format!("{credential:?}").contains("secret-test-value"));
}
