-- Terminal proposal expiry for durable external proposals.
-- `expired` is a terminal, non-approving state: the human review window
-- lapsed before any decision. It never creates a Memory, never revives on
-- duplicate or delayed approval attempts, and preserves the original
-- proposal, context, and audit trail. It is distinct from `rejected`
-- (explicit human No) and `deferred` (explicit human later).
ALTER TABLE memory_decisions
  DROP CONSTRAINT memory_decisions_decision_check,
  ADD CONSTRAINT memory_decisions_decision_check
    CHECK (decision IN ('pending', 'approved', 'rejected', 'deferred', 'superseded', 'expired')),
  ADD CONSTRAINT memory_decisions_expired_proposal_check
  CHECK (
    decision <> 'expired'
    OR (
      external_ref IS NOT NULL
      AND actor = 'human'
      AND proposal_json IS NOT NULL
      AND proposal_context IS NOT NULL
      AND proposal_version IS NOT NULL
      AND proposal_version > 0
      AND memory_id IS NULL
      AND decided_at IS NOT NULL
    )
  );
