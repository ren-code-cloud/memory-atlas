use crate::DecisionPlan;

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

/// Stable failure categories. Infrastructure details must not reach API clients.
#[derive(Debug, PartialEq, Eq)]
pub enum PersistenceError<E> {
    Conflict(PersistenceConflict),
    StaleVersion { expected: u32, actual: u32 },
    ReplayedChallenge,
    IdempotencyMismatch,
    Authorization(ApprovalAuthorizationFailure),
    Infrastructure(E),
}

/// Single application persistence port. There is no implementation in this
/// milestone. A concrete adapter owns transaction coordination so the
/// settlement effects cannot be independently committed.
pub trait AtomicSettlementStore {
    type Error;

    /// A real adapter must lock/revalidate the stored proposal and atomically
    /// commit the decision, canonical memory mutation (approve only),
    /// provenance, audit record, idempotency outcome, and challenge consumption
    /// for this exact proposal version/presentation/principal. A revision must
    /// supersede its predecessor and insert the successor atomically. Return
    /// success only after authoritative read-back; retries must resolve by the
    /// same idempotency key. `DecisionPlan` carries a crate-minted authorization
    /// binding for proposal ID/version/hash, principal, audience, presentation,
    /// challenge, exact action, and idempotency key. This contract alone does
    /// not establish durability or production authentication.
    fn settle_atomically(
        &mut self,
        plan: DecisionPlan,
    ) -> Result<PersistedSettlement, PersistenceError<Self::Error>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedSettlement {
    /// Stable identifier assigned by the persistence adapter after commit.
    pub decision_id: String,
    /// Present only when an approved decision created or linked canonical data.
    pub canonical_memory_id: Option<String>,
}
