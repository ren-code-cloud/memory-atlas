-- Migration 0006: Memory provenance (Stage 3.6)
-- memory_sources are pointers into the raw archive, never copies of evidence.
-- Impossible kind/reference combinations are rejected declaratively.

CREATE TABLE memory_sources (
  id           uuid PRIMARY KEY,
  memory_id    uuid        NOT NULL REFERENCES memories(id),
  kind         text        NOT NULL
               CHECK (kind IN ('raw_record', 'human_entry', 'external')),
  role         text        NOT NULL CHECK (role IN ('primary', 'supporting')),
  -- Present only when kind = 'raw_record' (session_id) or optionally for
  -- human_entry (the session where the human declared it).
  session_id   uuid,
  record_id    uuid,
  external_ref text,
  excerpt      text        CHECK (excerpt IS NULL OR char_length(excerpt) <= 280),
  note         text,
  created_at   timestamptz NOT NULL DEFAULT now(),
  -- Composite FK guarantees record_id always belongs to the cited session_id.
  FOREIGN KEY (record_id, session_id) REFERENCES raw_records(id, session_id),
  CHECK (
    (kind = 'raw_record'
      AND session_id IS NOT NULL AND record_id IS NOT NULL AND external_ref IS NULL)
    OR (kind = 'external'
      AND external_ref IS NOT NULL AND session_id IS NULL AND record_id IS NULL)
    OR (kind = 'human_entry'
      AND external_ref IS NULL AND record_id IS NULL)
  )
);

CREATE INDEX idx_memory_sources_memory ON memory_sources(memory_id);
CREATE INDEX idx_memory_sources_record ON memory_sources(record_id) WHERE record_id IS NOT NULL;
CREATE INDEX idx_memory_sources_session ON memory_sources(session_id) WHERE session_id IS NOT NULL;
