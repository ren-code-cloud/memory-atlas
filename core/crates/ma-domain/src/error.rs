use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentifierKind {
    ProposalId,
    ContentHash,
    IdempotencyKey,
    PrincipalId,
    PresentationId,
    ChallengeId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    InvalidIdentifier(IdentifierKind),
    InvalidVersion,
    AuthorizationRequired,
    AuthorizationBindingMismatch,
    StaleVersion { expected: u32, actual: u32 },
    ContentHashMismatch,
    IdempotencyConflict,
    AlreadySettled(ProposalStateName),
    InvalidTransition(ProposalStateName),
    RevisionMustChangeContent,
    VersionExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalStateName {
    Pending,
    Approved,
    Rejected,
    Deferred,
    Superseded,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier(kind) => write!(f, "invalid {kind:?}"),
            Self::InvalidVersion => f.write_str("proposal version must be positive"),
            Self::AuthorizationRequired => {
                f.write_str("authenticated presentation-bound decision evidence is required")
            }
            Self::AuthorizationBindingMismatch => {
                f.write_str("authorization evidence does not match this proposal version")
            }
            Self::StaleVersion { expected, actual } => {
                write!(
                    f,
                    "stale proposal version: expected {expected}, current {actual}"
                )
            }
            Self::ContentHashMismatch => f.write_str("proposal content hash does not match"),
            Self::IdempotencyConflict => {
                f.write_str("idempotency key was already used for a different request")
            }
            Self::AlreadySettled(state) => write!(f, "proposal is already settled as {state:?}"),
            Self::InvalidTransition(state) => {
                write!(f, "a proposal in state {state:?} cannot transition")
            }
            Self::RevisionMustChangeContent => {
                f.write_str("a revision must create a new immutable content version")
            }
            Self::VersionExhausted => f.write_str("proposal version cannot be incremented"),
        }
    }
}

impl std::error::Error for DomainError {}
