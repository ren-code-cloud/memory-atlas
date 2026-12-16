-- Durable task identity for cross-session continuity (P5-08B).
-- A task is a bounded unit of development work identified by the deterministic
-- task-boundary fingerprint over its origin session and record range. Tasks
-- are bookkeeping, never approval: creating, linking, or completing a task
-- never creates, approves, or mutates a Memory, proposal, or decision.
-- Sessions join tasks explicitly via atlas_task_sessions; similarity alone
-- never establishes task identity.
CREATE TABLE atlas_tasks (
  id                uuid        PRIMARY KEY,
  project_id        uuid        NULL REFERENCES projects(id),
  origin_session_id uuid        NOT NULL REFERENCES sessions(id),
  seq_first         integer     NOT NULL CHECK (seq_first >= 0),
  seq_last_exclusive integer    NOT NULL CHECK (seq_last_exclusive > seq_first),
  fingerprint       text        NOT NULL CHECK (fingerprint <> ''),
  fingerprint_version text      NOT NULL CHECK (fingerprint_version <> ''),
  assessment_fingerprint text   NULL,
  assessment_version integer    NULL CHECK (assessment_version IS NULL OR assessment_version > 0),
  signals           jsonb       NOT NULL DEFAULT '[]',
  reported_outcome  text        NOT NULL CHECK (reported_outcome IN ('completed-like', 'unresolved-like', 'unknown')),
  objective         text        NULL,
  status            text        NOT NULL DEFAULT 'active'
    CHECK (status IN ('active', 'completed', 'abandoned')),
  evidence          jsonb       NOT NULL DEFAULT '{}',
  parent_task_id    uuid        NULL REFERENCES atlas_tasks(id),
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now(),
  UNIQUE (fingerprint)
);

CREATE INDEX idx_atlas_tasks_project ON atlas_tasks(project_id) WHERE project_id IS NOT NULL;
CREATE INDEX idx_atlas_tasks_origin_session ON atlas_tasks(origin_session_id);
CREATE INDEX idx_atlas_tasks_status ON atlas_tasks(status);

-- Explicit session membership in a task. Roles: origin (registration),
-- continued (later session carrying the task forward), referenced (cited
-- without continuation). Inserted only by explicit operations, never inferred.
CREATE TABLE atlas_task_sessions (
  task_id    uuid        NOT NULL REFERENCES atlas_tasks(id),
  session_id uuid        NOT NULL REFERENCES sessions(id),
  role       text        NOT NULL CHECK (role IN ('origin', 'continued', 'referenced')),
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (task_id, session_id)
);

CREATE INDEX idx_atlas_task_sessions_session ON atlas_task_sessions(session_id);
