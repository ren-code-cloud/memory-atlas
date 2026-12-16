//! Pure proposal lifecycle rules for the incremental Memory Atlas Rust migration.
//!
//! This crate does not authenticate users, calculate content hashes, access a
//! database, or persist canonical memories. It produces a settlement plan only.
//! A future trusted API/authentication adapter in this crate may mint
//! [`AuthorizationEvidence`] after verifying the human principal, durable
//! presentation, and one-use challenge. No such adapter exists yet.

mod approval;
mod authorization;
mod error;
mod identity;
mod persistence;
mod proposal;

pub use approval::{
    ApprovalAction, ApprovalError, ApprovalEvidenceReader, ApprovalOutcome,
    AuthenticationCredential, ChallengeStatus, DurableChallenge, DurablePresentation,
    IdempotencyLookup, TrustedApprovalBoundary, TrustedPrincipalVerifier, UntrustedApprovalRequest,
};
pub use authorization::AuthorizationEvidence;
pub use error::{DomainError, IdentifierKind, ProposalStateName};
pub use identity::{
    ChallengeId, ContentHash, IdempotencyKey, PresentationId, PrincipalId, ProposalId,
    ProposalVersion,
};
pub use persistence::{
    ApprovalAuthorizationFailure, AtomicSettlementStore, PersistedSettlement, PersistenceConflict,
    PersistenceError,
};
pub use proposal::{
    DecisionAction, DecisionPlan, DecisionReceipt, DecisionRequest, Proposal, ProposalState,
    ProposalVersionRef, RevisionTarget, TransitionOutcome,
};

#[cfg(test)]
mod tests;
