-- Migration 0012: Human memory decision records (Phase 9)
-- The explicit, auditable human governance boundary:
--   AI analysis → HUMAN DECISION → authorized canonical mutation
-- A decision row records what the human decided about an understood
-- candidate, when, who decided it, and (for approvals) which canonical
-- Memory resulted. The row is an AUDIT record — never AI analysis, never a
-- mutation trigger by itself. Candidate content is NOT duplicated here; the
-- candidate/session/memory references carry the provenance.
--
-- States: approved (authorized canonical creation through the existing
-- extraction path) / rejected (no canonical Memory; evidence preserved) /
-- deferred (reviewed but intentionally postponed; remains reviewable).
-- Idempotency: UNIQUE (candidate_id, decision, actor) — a re-submission of
-- the same decision is a duplicate, never a second canonical outcome.
-- Actor: human decisions only in Phase 9 (the authority); the enum keeps
-- room for future explicit flows without implying AI authority.

CREATE TABLE memory_decisions (
  id           uuid PRIMARY KEY,
  candidate_id text        NOT NULL CHECK (length(btrim(candidate_id)) > 0
                                         AND char_length(candidate_id) <= 64),
  session_id   uuid        NOT NULL REFERENCES sessions(id),
  decision     text        NOT NULL
               CHECK (decision IN ('approved', 'rejected', 'deferred')),
  actor        text        NOT NULL DEFAULT 'human'
               CHECK (actor IN ('human', 'agent', 'system')),
  note         text        CHECK (note IS NULL OR char_length(note) <= 500),
  memory_id    uuid        REFERENCES memories(id),
  created_at   timestamptz NOT NULL DEFAULT now(),
  UNIQUE (candidate_id, decision, actor)
);

CREATE INDEX idx_memory_decisions_session ON memory_decisions(session_id);
CREATE INDEX idx_memory_decisions_memory ON memory_decisions(memory_id);
