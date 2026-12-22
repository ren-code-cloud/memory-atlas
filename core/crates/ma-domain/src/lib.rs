//! Pure proposal lifecycle rules for the incremental Memory Atlas Rust
//! migration.
//!
//! This crate does not authenticate users, construct trusted principals,
//! calculate content hashes, access a database, or persist canonical
//! memories. It produces an inert settlement plan only. Trusted identity and
//! authorization construction belongs to `ma-identity`, which depends on this
//! crate and never the reverse.

mod error;
mod identity;
mod persistence;
mod proposal;

pub use error::{DomainError, IdentifierKind, ProposalStateName};
pub use identity::{
    ChallengeId, ContentHash, IdempotencyKey, PresentationId, PrincipalId, ProposalId,
    ProposalVersion,
};
pub use persistence::{
    ApprovalAuthorizationFailure, PersistedSettlement, PersistenceConflict, PersistenceError,
};
pub use proposal::{
    DecisionAction, DecisionPlan, DecisionReceipt, DecisionRequest, Proposal, ProposalState,
    ProposalVersionRef, RevisionTarget, TransitionOutcome,
};

#[cfg(test)]
mod tests;
