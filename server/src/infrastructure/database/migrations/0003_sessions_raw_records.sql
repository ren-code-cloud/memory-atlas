-- Migration 0003: Sessions and RawRecords (the Raw Archive)
-- Sessions are bounded units of Human+AI work; raw_records are immutable
-- atomic evidence. No updated_at on raw history: it never changes.

CREATE TABLE sessions (
  id                   uuid PRIMARY KEY,
  project_id           uuid REFERENCES projects(id),
  title                text        NOT NULL CHECK (length(btrim(title)) > 0),
  kind                 text        NOT NULL
                       CHECK (kind IN ('chat', 'coding_agent', 'research', 'planning', 'manual_note')),
  started_at           timestamptz NOT NULL,
  ended_at             timestamptz,
  understanding_status text        NOT NULL DEFAULT 'pending'
                       CHECK (understanding_status IN ('pending', 'understood', 'failed')),
  summary              text,
  origin_tool          text,
  CHECK (ended_at IS NULL OR ended_at >= started_at)
);

CREATE TABLE raw_records (
  id          uuid PRIMARY KEY,
  session_id  uuid        NOT NULL REFERENCES sessions(id),
  sequence    integer     NOT NULL CHECK (sequence >= 0),
  kind        text        NOT NULL
              CHECK (kind IN ('message', 'tool_output', 'work_event', 'file_change', 'note')),
  author      text        NOT NULL CHECK (author IN ('human', 'agent', 'tool', 'system')),
  content     text        NOT NULL,
  occurred_at timestamptz NOT NULL,
  -- (id, session_id) exists so memory_sources can enforce composite referential
  -- integrity: a source record reference always belongs to the cited session.
  UNIQUE (id, session_id),
  UNIQUE (session_id, sequence)
);

CREATE INDEX idx_sessions_project ON sessions(project_id);
CREATE INDEX idx_sessions_started_at ON sessions(started_at DESC);
CREATE INDEX idx_raw_records_session_order ON raw_records(session_id, sequence);
