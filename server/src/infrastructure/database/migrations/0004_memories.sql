-- Migration 0004: Memories (the durable knowledge layer)
-- Maps the Phase 2 canonical Memory entity. Controlled values are enforced
-- with CHECK-constrained text (not PG enums) so future taxonomy evolution is a
-- plain migration, and the domain remains the semantic source of truth.

CREATE TABLE memories (
  id                     uuid PRIMARY KEY,
  type                   text        NOT NULL
                         CHECK (type IN (
                           'decision', 'requirement', 'constraint', 'problem',
                           'root_cause', 'solution', 'lesson',
                           'technical_knowledge', 'unresolved_work'
                         )),
  scope                  text        NOT NULL CHECK (scope IN ('project', 'global')),
  project_id             uuid        REFERENCES projects(id),
  title                  text        NOT NULL CHECK (length(btrim(title)) > 0),
  content                text        NOT NULL CHECK (length(btrim(content)) > 0),
  summary                text        NOT NULL,
  importance             text        NOT NULL DEFAULT 'medium'
                         CHECK (importance IN ('critical', 'high', 'medium', 'low')),
  confidence             numeric(4,3) NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  status                 text        NOT NULL DEFAULT 'active'
                         CHECK (status IN ('active', 'superseded', 'invalidated', 'archived')),
  created_at             timestamptz NOT NULL DEFAULT now(),
  updated_at             timestamptz NOT NULL DEFAULT now(),
  knowledge_effective_at timestamptz,
  -- Structural half of the scope invariant; the domain owns the semantics.
  CHECK (
    (scope = 'project' AND project_id IS NOT NULL)
    OR (scope = 'global' AND project_id IS NULL)
  )
);

-- Feature association is optional and many-to-many.
CREATE TABLE memory_features (
  memory_id  uuid NOT NULL REFERENCES memories(id),
  feature_id uuid NOT NULL REFERENCES features(id),
  PRIMARY KEY (memory_id, feature_id)
);

CREATE INDEX idx_memories_project ON memories(project_id) WHERE project_id IS NOT NULL;
CREATE INDEX idx_memories_status ON memories(status);
CREATE INDEX idx_memories_type ON memories(type);
CREATE INDEX idx_memories_timeline ON memories(COALESCE(knowledge_effective_at, created_at) DESC);
