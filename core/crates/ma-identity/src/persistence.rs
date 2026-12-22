use ma_domain::{DecisionPlan, PersistedSettlement, PersistenceError};

use crate::VerifiedDecision;

/// Single application persistence port for an authorized settlement.
///
/// No implementation exists in this milestone. A concrete adapter owns
/// transaction coordination so settlement effects cannot be independently
/// committed. The verified decision is required beside the pure plan, so an
/// ordinary domain plan cannot authorize persistence on its own.
pub trait AtomicSettlementStore {
    type Error;

    fn settle_atomically(
        &mut self,
        plan: &DecisionPlan,
        decision: &VerifiedDecision,
    ) -> Result<PersistedSettlement, PersistenceError<Self::Error>>;
}
