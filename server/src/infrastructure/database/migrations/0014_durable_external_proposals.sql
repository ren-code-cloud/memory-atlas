-- Keep the exact native approval proposal in the existing governance ledger.
-- `pending` is durable proposal state; final decisions still flow through
-- MemoryDecisionService and approved Memory + decision remain one transaction.
ALTER TABLE memory_decisions
  DROP CONSTRAINT memory_decisions_decision_check,
  ADD CONSTRAINT memory_decisions_decision_check
    CHECK (decision IN ('pending', 'approved', 'rejected', 'deferred', 'superseded')),
  ADD COLUMN proposal_json jsonb,
  ADD COLUMN proposal_context jsonb,
  ADD COLUMN proposal_version integer,
  ADD COLUMN presented_at timestamptz,
  ADD COLUMN decided_at timestamptz;

ALTER TABLE memory_decisions
  ADD CONSTRAINT memory_decisions_pending_proposal_check
  CHECK (
    decision <> 'pending'
    OR (
      external_ref IS NOT NULL
      AND actor = 'human'
      AND proposal_json IS NOT NULL
      AND proposal_context IS NOT NULL
      AND proposal_version IS NOT NULL
      AND proposal_version > 0
      AND memory_id IS NULL
      AND decided_at IS NULL
    )
  );

CREATE UNIQUE INDEX idx_memory_decisions_one_pending_external
  ON memory_decisions((split_part(external_ref, '/task/', 1)))
  WHERE decision = 'pending';

CREATE INDEX idx_memory_decisions_pending_external_session
  ON memory_decisions(external_ref, created_at DESC)
  WHERE decision = 'pending';
