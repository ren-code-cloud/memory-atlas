use ma_domain::{
    ChallengeId, DecisionRequest, DomainError, PersistedSettlement, PresentationId, Proposal,
    TransitionOutcome,
};

use crate::decision::VerifiedDecision;
use crate::error::{ApprovalError, IdentityError};
use crate::evidence::{
    ApprovalAction, AuthenticationCredential, AuthorizationEvidence, ChallengeStatus,
    DurableChallenge, DurablePresentation, IdempotencyLookup,
};
use crate::principal::HumanPrincipal;

/// Outcome of one trusted approval authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizeOutcome {
    Authorized(VerifiedDecision),
    Duplicate(PersistedSettlement),
}

/// Private credential verifier. Only this crate can implement it.
pub(crate) trait PrincipalVerifier {
    fn verify(
        &self,
        credential: &AuthenticationCredential,
    ) -> Result<HumanPrincipal, ApprovalError>;
}

/// Private durable evidence reader. Only this crate can implement it.
pub(crate) trait EvidenceReader {
    fn presentation(
        &self,
        id: &PresentationId,
    ) -> Result<Option<DurablePresentation>, ApprovalError>;

    fn challenge(&self, id: &ChallengeId) -> Result<Option<DurableChallenge>, ApprovalError>;

    fn idempotency(
        &self,
        principal: &HumanPrincipal,
        proposal: &Proposal,
        request: &DecisionRequest,
        presentation: &PresentationId,
        challenge: &ChallengeId,
        audience: &str,
    ) -> Result<IdempotencyLookup, ApprovalError>;
}

/// Trusted approval authority boundary.
///
/// No verifier can be supplied by downstream code. The only public
/// constructor is [`ApprovalAuthority::unavailable`], which fails closed.
/// Production verifier wiring arrives with the accounts-backed identity work
/// in MA-IMP-03.
pub struct ApprovalAuthority {
    verifier: Option<Box<dyn PrincipalVerifier>>,
    evidence: Option<Box<dyn EvidenceReader>>,
}

impl ApprovalAuthority {
    /// A boundary with no verifier and no evidence source. Every attempt
    /// fails closed.
    pub fn unavailable() -> Self {
        Self {
            verifier: None,
            evidence: None,
        }
    }

    /// Authorizes one approval attempt.
    ///
    /// The credential is verified inside this crate. The caller cannot supply
    /// a principal. A durable exact retry resolves as [`AuthorizeOutcome::Duplicate`]
    /// before any challenge consumption check. No public constructor supplies
    /// a verifier in this build, so this returns [`IdentityError::VerifierUnavailable`].
    pub fn authorize(
        &self,
        proposal: &Proposal,
        request: &DecisionRequest,
        presentation_id: &PresentationId,
        challenge_id: &ChallengeId,
        credential: &[u8],
        audience: &str,
        now: u64,
    ) -> Result<AuthorizeOutcome, IdentityError> {
        let verifier = self
            .verifier
            .as_ref()
            .ok_or(IdentityError::VerifierUnavailable)?;
        let evidence = self
            .evidence
            .as_ref()
            .ok_or(IdentityError::EvidenceUnavailable)?;

        let credential = AuthenticationCredential::from_input(credential);
        let principal = verifier
            .verify(&credential)
            .map_err(IdentityError::Kernel)?;

        // Audience and principal binding are checked before a durable exact
        // retry can resolve, so a retry never bypasses them. Challenge status
        // is checked only for a new request, because an exact retry is
        // expected to find a consumed challenge.
        let challenge = evidence
            .challenge(challenge_id)
            .map_err(IdentityError::Kernel)?
            .ok_or(IdentityError::Kernel(ApprovalError::ChallengeMissing))?;
        if &challenge.principal != principal.principal_id() {
            return Err(IdentityError::Kernel(ApprovalError::WrongPrincipal));
        }
        if challenge.audience != audience {
            return Err(IdentityError::Kernel(ApprovalError::WrongAudience));
        }
        if challenge.action != ApprovalAction::from(&request.action) {
            return Err(IdentityError::Kernel(ApprovalError::WrongAction));
        }
        // Presentation, proposal and request bindings are checked before a
        // durable exact retry can resolve. A matching idempotency key alone
        // is never enough.
        let challenge_binding_matches = challenge.presentation_id == *presentation_id
            && challenge.proposal_id == *proposal.id()
            && challenge.version == proposal.version()
            && challenge.content_hash == *proposal.content_hash()
            && request.expected_version == proposal.version()
            && request.expected_content_hash == *proposal.content_hash();
        if !challenge_binding_matches {
            return Err(IdentityError::Kernel(ApprovalError::BindingMismatch));
        }

        match evidence
            .idempotency(
                &principal,
                proposal,
                request,
                presentation_id,
                challenge_id,
                audience,
            )
            .map_err(IdentityError::Kernel)?
        {
            IdempotencyLookup::NewRequest => {}
            IdempotencyLookup::ExactRetry(result) => {
                return Ok(AuthorizeOutcome::Duplicate(result));
            }
            IdempotencyLookup::Conflict => {
                return Err(IdentityError::Kernel(ApprovalError::Domain(
                    DomainError::IdempotencyConflict,
                )));
            }
        }

        let presentation = evidence
            .presentation(presentation_id)
            .map_err(IdentityError::Kernel)?
            .ok_or(IdentityError::Kernel(ApprovalError::PresentationMissing))?;
        let presentation_binding_matches = challenge.id == *challenge_id
            && presentation.id == challenge.presentation_id
            && presentation.proposal_id == *proposal.id()
            && presentation.version == proposal.version()
            && presentation.content_hash == *proposal.content_hash();
        if !presentation_binding_matches {
            return Err(IdentityError::Kernel(ApprovalError::BindingMismatch));
        }

        match challenge.status {
            ChallengeStatus::Active => {}
            ChallengeStatus::Consumed => {
                return Err(IdentityError::Kernel(ApprovalError::Replayed))
            }
            ChallengeStatus::Revoked => return Err(IdentityError::Kernel(ApprovalError::Revoked)),
            ChallengeStatus::Superseded => {
                return Err(IdentityError::Kernel(ApprovalError::Superseded))
            }
        }
        if now >= challenge.expires_at {
            return Err(IdentityError::Kernel(ApprovalError::Expired));
        }

        let authorization = AuthorizationEvidence::from_verified_boundary(
            principal,
            presentation_id.clone(),
            challenge_id.clone(),
            proposal.id().clone(),
            proposal.version(),
            proposal.content_hash().clone(),
            audience.to_owned(),
            request.action.clone(),
            request.idempotency_key.clone(),
        );
        match proposal.plan_decision(request) {
            Ok(TransitionOutcome::Applied(_)) => Ok(AuthorizeOutcome::Authorized(
                VerifiedDecision::minted(&authorization),
            )),
            Ok(TransitionOutcome::Duplicate(_)) => Err(IdentityError::Kernel(
                ApprovalError::Domain(DomainError::IdempotencyConflict),
            )),
            Err(error) => Err(IdentityError::Kernel(ApprovalError::Domain(error))),
        }
    }

    /// Crate-local test wiring. Never available downstream.
    #[cfg(test)]
    pub(crate) fn configured(
        verifier: impl PrincipalVerifier + 'static,
        evidence: impl EvidenceReader + 'static,
    ) -> Self {
        Self {
            verifier: Some(Box::new(verifier)),
            evidence: Some(Box::new(evidence)),
        }
    }
}
