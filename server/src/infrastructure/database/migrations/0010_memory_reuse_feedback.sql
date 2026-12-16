-- Migration 0010: Memory reuse feedback (Gap 4)
-- EVIDENCE layer — never a Memory mutation. Feedback records what happened
-- AFTER a Memory was delivered as context, attributed to an actor, so the
-- system can reliably answer "what happened after this Memory was delivered?"
-- without changing the canonical Memory itself. Feedback must never become
-- filtering, ranking, invalidation, rewriting, or automatic evolution: those
-- remain future human-reviewed decisions (Gap 4 gate).
--
-- Exposure remains the EXISTING delivered-note evidence in the raw archive
-- (the capture plugin records 'delivered reference context: ... ids=...' per
-- turn); feedback rows carry session_id to join against that archive evidence.

CREATE TABLE memory_reuse_feedback (
  id                   uuid PRIMARY KEY,
  memory_id            uuid        NOT NULL REFERENCES memories(id),
  session_id           uuid        NOT NULL REFERENCES sessions(id),
  outcome              text        NOT NULL
                       CHECK (outcome IN (
                         'useful', 'partially_useful', 'not_useful',
                         'incorrect', 'outdated'
                       )),
  reuse_action         text        NOT NULL
                       CHECK (reuse_action IN ('used_as_is', 'adapted', 'not_used')),
  actor                text        NOT NULL DEFAULT 'human'
                       CHECK (actor IN ('human', 'agent', 'system')),
  note                 text        CHECK (note IS NULL OR char_length(note) <= 500),
  applicability_status text
                       CHECK (applicability_status IS NULL OR applicability_status IN (
                         'applicable', 'partially_applicable', 'not_applicable', 'uncertain'
                       )),
  created_at           timestamptz NOT NULL DEFAULT now(),
  -- Intentional idempotency: the same actor reporting the SAME outcome for the
  -- SAME delivery is a duplicate, not a new event.
  UNIQUE (memory_id, session_id, outcome, reuse_action, actor)
);

CREATE INDEX idx_memory_reuse_feedback_memory ON memory_reuse_feedback(memory_id);
CREATE INDEX idx_memory_reuse_feedback_session ON memory_reuse_feedback(session_id);
