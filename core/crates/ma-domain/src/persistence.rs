#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersistenceConflict {
    ProposalAlreadySettled,
    UniqueDecisionConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalAuthorizationFailure {
    MissingEvidence,
    InvalidEvidence,
    PrincipalNotPermitted,
}

/// Stable failure categories. Infrastructure details must not reach API
/// clients.
#[derive(Debug, PartialEq, Eq)]
pub enum PersistenceError<E> {
    Conflict(PersistenceConflict),
    StaleVersion { expected: u32, actual: u32 },
    ReplayedChallenge,
    IdempotencyMismatch,
    Authorization(ApprovalAuthorizationFailure),
    Infrastructure(E),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedSettlement {
    /// Stable identifier assigned by the persistence adapter after commit.
    pub decision_id: String,
    /// Present only when an approved decision created or linked canonical data.
    pub canonical_memory_id: Option<String>,
}
