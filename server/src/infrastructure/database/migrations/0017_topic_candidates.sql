-- Durable topic-candidate ledger for multi-topic persistence and review
-- continuity (P5-08C). Topic candidates are analytical interpretations over
-- session evidence; they are bookkeeping, never approval: registering,
-- reviewing, or task-linking a candidate never creates, approves, or mutates
-- a Memory, proposal, embedding, or decision.
--
-- atlas_topic_candidates stores one row per deterministically-identified
-- candidate. Identity (candidate_fingerprint) binds the source session, the
-- exact supporting record set, and the candidate content, so repeated
-- processing, worker restarts, API retries, and concurrent registration all
-- converge on one row. Similarity is never identity: different record sets
-- or different content always yield different fingerprints.
--
-- Review state lives on the candidate row (current status only); every
-- transition is appended to atlas_topic_candidate_reviews, which is the
-- audit history and is never updated or deleted. Terminal review outcomes
-- (accepted, rejected, deferred) are immutable: the service layer only
-- transitions out of undecided states with a conditional update, so
-- restarts and races cannot silently reopen them. Candidate review states
-- are distinct from permanent-memory approval states and never imply it.
CREATE TABLE atlas_topic_candidates (
  id                uuid        PRIMARY KEY,
  project_id        uuid        NULL REFERENCES projects(id),
  session_id        uuid        NOT NULL REFERENCES sessions(id),
  task_id           uuid        NULL REFERENCES atlas_tasks(id),
  candidate_fingerprint text   NOT NULL CHECK (candidate_fingerprint <> ''),
  title             text        NOT NULL CHECK (title <> '' AND char_length(title) <= 300),
  summary           text        NOT NULL CHECK (summary <> '' AND char_length(summary) <= 4000),
  why_discussed     text        NULL CHECK (why_discussed IS NULL OR char_length(why_discussed) <= 2000),
  why_needed        text        NULL CHECK (why_needed IS NULL OR char_length(why_needed) <= 2000),
  why_important     text        NULL CHECK (why_important IS NULL OR char_length(why_important) <= 2000),
  confidence        double precision NULL CHECK (confidence IS NULL OR (confidence >= 0 AND confidence <= 1)),
  knowledge_hash    text        NULL CHECK (knowledge_hash IS NULL OR knowledge_hash ~ '^[a-fA-F0-9]{64}$'),
  document_hash     text        NULL CHECK (document_hash IS NULL OR document_hash ~ '^[a-fA-F0-9]{64}$'),
  source_record_ids jsonb       NOT NULL DEFAULT '[]',
  source_sequence_range jsonb   NOT NULL DEFAULT '{}',
  coverage          jsonb       NOT NULL DEFAULT '{}',
  status            text        NOT NULL DEFAULT 'discovered'
    CHECK (status IN ('discovered', 'awaiting_review', 'in_review', 'accepted', 'rejected', 'deferred')),
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now(),
  UNIQUE (candidate_fingerprint)
);

CREATE INDEX idx_atlas_topic_candidates_session ON atlas_topic_candidates(session_id);
CREATE INDEX idx_atlas_topic_candidates_task ON atlas_topic_candidates(task_id)
  WHERE task_id IS NOT NULL;
CREATE INDEX idx_atlas_topic_candidates_project ON atlas_topic_candidates(project_id)
  WHERE project_id IS NOT NULL;
-- Undecided-candidate lookup (restart recovery / review queue). Partial so
-- decided rows never enter the review fast path.
CREATE INDEX idx_atlas_topic_candidates_undecided ON atlas_topic_candidates(status, created_at)
  WHERE status IN ('discovered', 'awaiting_review', 'in_review');

-- Append-only review history for topic candidates. Rows are inserted on
-- every review transition and on task-association events (which record
-- from_status = to_status = the unchanged current status); rows are never
-- updated or deleted.
CREATE TABLE atlas_topic_candidate_reviews (
  id           uuid        PRIMARY KEY,
  candidate_id uuid        NOT NULL REFERENCES atlas_topic_candidates(id),
  from_status  text        NOT NULL
    CHECK (from_status IN ('discovered', 'awaiting_review', 'in_review', 'accepted', 'rejected', 'deferred')),
  to_status    text        NOT NULL
    CHECK (to_status IN ('discovered', 'awaiting_review', 'in_review', 'accepted', 'rejected', 'deferred')),
  actor        text        NULL CHECK (actor IS NULL OR (actor <> '' AND char_length(actor) <= 200)),
  note         text        NULL CHECK (note IS NULL OR char_length(note) <= 2000),
  created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX idx_atlas_topic_candidate_reviews_candidate
  ON atlas_topic_candidate_reviews(candidate_id, created_at);
