use ma_domain::{
    ApprovalAuthorizationFailure, ChallengeId, ContentHash, DecisionAction, DecisionRequest,
    DomainError, IdempotencyKey, PersistedSettlement, PresentationId, PrincipalId, Proposal,
    ProposalId, ProposalVersion, RevisionTarget, TransitionOutcome,
};

use crate::authority::{ApprovalAuthority, AuthorizeOutcome, EvidenceReader, PrincipalVerifier};
use crate::error::{ApprovalError, IdentityError};
use crate::evidence::{
    ApprovalAction, AuthenticationCredential, ChallengeStatus, DurableChallenge,
    DurablePresentation, IdempotencyLookup,
};
use crate::principal::HumanPrincipal;

struct TestVerifier;

impl PrincipalVerifier for TestVerifier {
    fn verify(
        &self,
        credential: &AuthenticationCredential,
    ) -> Result<HumanPrincipal, ApprovalError> {
        match credential.as_bytes() {
            b"trusted-test-credential" => Ok(HumanPrincipal::verified(
                PrincipalId::new("verified-test-user").unwrap(),
            )),
            _ => Err(ApprovalError::VerificationFailed),
        }
    }
}

#[derive(Clone)]
struct TestEvidence {
    presentation: Option<DurablePresentation>,
    challenge: Option<DurableChallenge>,
    idempotency: IdempotencyLookup,
}

impl EvidenceReader for TestEvidence {
    fn presentation(
        &self,
        id: &PresentationId,
    ) -> Result<Option<DurablePresentation>, ApprovalError> {
        Ok(self.presentation.clone().filter(|record| &record.id == id))
    }

    fn challenge(&self, id: &ChallengeId) -> Result<Option<DurableChallenge>, ApprovalError> {
        Ok(self.challenge.clone().filter(|record| &record.id == id))
    }

    fn idempotency(
        &self,
        _principal: &HumanPrincipal,
        _proposal: &Proposal,
        _request: &DecisionRequest,
        _presentation: &PresentationId,
        _challenge: &ChallengeId,
        _audience: &str,
    ) -> Result<IdempotencyLookup, ApprovalError> {
        Ok(self.idempotency.clone())
    }
}

struct BoundaryFixture {
    proposal: Proposal,
    request: DecisionRequest,
    presentation_id: PresentationId,
    challenge_id: ChallengeId,
    evidence: TestEvidence,
}

fn boundary_fixture() -> BoundaryFixture {
    let proposal = pending();
    let presentation_id = PresentationId::new("presentation-01").unwrap();
    let challenge_id = ChallengeId::new("challenge-01").unwrap();
    let request = request(&proposal, DecisionAction::Approve, "boundary-idempotency");
    let evidence = TestEvidence {
        idempotency: IdempotencyLookup::NewRequest,
        presentation: Some(DurablePresentation {
            id: presentation_id.clone(),
            proposal_id: proposal.id().clone(),
            version: proposal.version(),
            content_hash: proposal.content_hash().clone(),
        }),
        challenge: Some(DurableChallenge {
            id: challenge_id.clone(),
            presentation_id: presentation_id.clone(),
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
    BoundaryFixture {
        proposal,
        request,
        presentation_id,
        challenge_id,
        evidence,
    }
}

fn authorize(fixture: &BoundaryFixture, now: u64) -> Result<AuthorizeOutcome, IdentityError> {
    ApprovalAuthority::configured(TestVerifier, fixture.evidence.clone()).authorize(
        &fixture.proposal,
        &fixture.request,
        &fixture.presentation_id,
        &fixture.challenge_id,
        b"trusted-test-credential",
        "memory-atlas-local-ui",
        now,
    )
}

fn authorized_plan(fixture: &BoundaryFixture) -> ma_domain::DecisionPlan {
    let outcome = authorize(fixture, 50).expect("authorization succeeds");
    match outcome {
        AuthorizeOutcome::Authorized(_) => {
            match fixture.proposal.plan_decision(&fixture.request).unwrap() {
                TransitionOutcome::Applied(plan) => plan,
                TransitionOutcome::Duplicate(_) => panic!("fixture must apply"),
            }
        }
        AuthorizeOutcome::Duplicate(_) => panic!("fixture unexpectedly returned a retry"),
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

fn request(proposal: &Proposal, action: DecisionAction, request_key: &str) -> DecisionRequest {
    DecisionRequest::new(
        proposal.version(),
        proposal.content_hash().clone(),
        key(request_key),
        action,
    )
}

fn settlement() -> PersistedSettlement {
    PersistedSettlement {
        decision_id: "decision-01".into(),
        canonical_memory_id: Some("memory-01".into()),
    }
}

#[test]
fn trusted_boundary_accepts_exact_durable_binding() {
    let fixture = boundary_fixture();
    let outcome = authorize(&fixture, 50).expect("authorize");
    let decision = match outcome {
        AuthorizeOutcome::Authorized(decision) => decision,
        AuthorizeOutcome::Duplicate(_) => panic!("unexpected duplicate"),
    };
    assert_eq!(decision.principal_id().as_str(), "verified-test-user");
    assert_eq!(decision.challenge_id().as_str(), "challenge-01");
    assert_eq!(decision.presentation_id().as_str(), "presentation-01");
    assert_eq!(decision.proposal_id(), fixture.proposal.id());
    assert_eq!(decision.version(), version(1));
    assert_eq!(decision.content_hash(), &content_hash('b'));
    assert_eq!(decision.audience(), "memory-atlas-local-ui");
    assert_eq!(decision.action(), &DecisionAction::Approve);
    assert_eq!(decision.idempotency_key().as_str(), "boundary-idempotency");
    let plan = authorized_plan(&fixture);
    assert_eq!(
        plan.settled_proposal.state(),
        ma_domain::ProposalState::Approved
    );
}

#[test]
fn unavailable_authority_fails_closed() {
    let fixture = boundary_fixture();
    let outcome = ApprovalAuthority::unavailable().authorize(
        &fixture.proposal,
        &fixture.request,
        &fixture.presentation_id,
        &fixture.challenge_id,
        b"trusted-test-credential",
        "memory-atlas-local-ui",
        50,
    );
    assert_eq!(outcome, Err(IdentityError::VerifierUnavailable));
}

#[test]
fn untrusted_credential_fails_closed() {
    let fixture = boundary_fixture();
    let outcome = ApprovalAuthority::configured(TestVerifier, fixture.evidence.clone()).authorize(
        &fixture.proposal,
        &fixture.request,
        &fixture.presentation_id,
        &fixture.challenge_id,
        b"forged",
        "memory-atlas-local-ui",
        50,
    );
    assert_eq!(
        outcome,
        Err(IdentityError::Kernel(ApprovalError::VerificationFailed))
    );
}

#[test]
fn missing_presentation_or_challenge_is_rejected() {
    let mut fixture = boundary_fixture();
    fixture.evidence.presentation = None;
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::PresentationMissing))
    );

    let mut fixture = boundary_fixture();
    fixture.evidence.challenge = None;
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::ChallengeMissing))
    );
}

#[test]
fn binding_mismatches_are_rejected() {
    let mut fixture = boundary_fixture();
    fixture.evidence.challenge.as_mut().unwrap().content_hash = content_hash('e');
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::BindingMismatch))
    );

    let mut fixture = boundary_fixture();
    fixture.request.expected_version = version(2);
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::BindingMismatch))
    );
}

#[test]
fn expired_wrong_principal_action_and_audience_are_rejected() {
    let fixture = boundary_fixture();
    assert_eq!(
        authorize(&fixture, 100),
        Err(IdentityError::Kernel(ApprovalError::Expired))
    );

    let mut fixture = boundary_fixture();
    fixture.evidence.challenge.as_mut().unwrap().principal =
        PrincipalId::new("other-user").unwrap();
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::WrongPrincipal))
    );

    let mut fixture = boundary_fixture();
    fixture.evidence.challenge.as_mut().unwrap().action = ApprovalAction::Reject;
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::WrongAction))
    );

    let mut fixture = boundary_fixture();
    fixture.evidence.challenge.as_mut().unwrap().audience = "another-client".into();
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::WrongAudience))
    );
}

#[test]
fn consumed_revoked_and_superseded_challenges_are_rejected() {
    for (status, expected) in [
        (ChallengeStatus::Consumed, ApprovalError::Replayed),
        (ChallengeStatus::Revoked, ApprovalError::Revoked),
        (ChallengeStatus::Superseded, ApprovalError::Superseded),
    ] {
        let mut fixture = boundary_fixture();
        fixture.evidence.challenge.as_mut().unwrap().status = status;
        assert_eq!(
            authorize(&fixture, 50),
            Err(IdentityError::Kernel(expected))
        );
    }
}

#[test]
fn revision_input_requires_revision_challenge_and_never_approves() {
    let mut fixture = boundary_fixture();
    fixture.request.action = DecisionAction::Revise(RevisionTarget {
        content_hash: content_hash('c'),
    });
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::WrongAction))
    );
}

#[test]
fn repeated_authorization_is_deterministic_but_requires_atomic_store_for_replay_protection() {
    let fixture = boundary_fixture();
    let first = authorize(&fixture, 50).unwrap();
    let repeated = authorize(&fixture, 50).unwrap();
    assert_eq!(first, repeated);
    // The fake evidence reader remains Active on purpose: only a durable
    // atomic store can consume a challenge across calls.
}

#[test]
fn exact_retry_uses_durable_idempotency_result_before_consumed_challenge_check() {
    let mut fixture = boundary_fixture();
    fixture.evidence.challenge.as_mut().unwrap().status = ChallengeStatus::Consumed;
    fixture.evidence.idempotency = IdempotencyLookup::ExactRetry(settlement());
    assert_eq!(
        authorize(&fixture, 50),
        Ok(AuthorizeOutcome::Duplicate(settlement()))
    );
}

#[test]
fn exact_retry_does_not_bypass_audience_binding() {
    let mut fixture = boundary_fixture();
    fixture.evidence.challenge.as_mut().unwrap().status = ChallengeStatus::Consumed;
    fixture.evidence.idempotency = IdempotencyLookup::ExactRetry(settlement());
    let outcome = ApprovalAuthority::configured(TestVerifier, fixture.evidence.clone()).authorize(
        &fixture.proposal,
        &fixture.request,
        &fixture.presentation_id,
        &fixture.challenge_id,
        b"trusted-test-credential",
        "wrong-audience",
        50,
    );
    assert_eq!(
        outcome,
        Err(IdentityError::Kernel(ApprovalError::WrongAudience))
    );
}

#[test]
fn matching_idempotency_key_from_another_principal_is_rejected() {
    let mut fixture = boundary_fixture();
    fixture.evidence.idempotency = IdempotencyLookup::ExactRetry(settlement());
    fixture.evidence.challenge.as_mut().unwrap().principal =
        PrincipalId::new("other-user").unwrap();
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::WrongPrincipal))
    );
}

#[test]
fn matching_idempotency_key_with_different_presentation_is_rejected() {
    let mut fixture = boundary_fixture();
    fixture.evidence.idempotency = IdempotencyLookup::ExactRetry(settlement());
    fixture.presentation_id = PresentationId::new("other-presentation").unwrap();
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::BindingMismatch))
    );
}

#[test]
fn changed_request_with_existing_idempotency_key_is_rejected() {
    let mut fixture = boundary_fixture();
    fixture.evidence.idempotency = IdempotencyLookup::Conflict;
    assert_eq!(
        authorize(&fixture, 50),
        Err(IdentityError::Kernel(ApprovalError::Domain(
            DomainError::IdempotencyConflict
        )))
    );
}

#[test]
fn credential_debug_output_redacts_bytes() {
    let credential = AuthenticationCredential::from_input(b"secret-test-value");
    assert_eq!(
        format!("{credential:?}"),
        "AuthenticationCredential([REDACTED])"
    );
    assert!(!format!("{credential:?}").contains("secret-test-value"));
}

#[test]
fn persistence_authorization_failure_is_typed() {
    use ma_domain::PersistenceError;

    assert_eq!(
        PersistenceError::<()>::Authorization(ApprovalAuthorizationFailure::MissingEvidence),
        PersistenceError::Authorization(ApprovalAuthorizationFailure::MissingEvidence)
    );
}
