-- Migration 0007: Memory relationships (Stage 3.5)
-- First-class typed edges of the knowledge graph.
-- Directional types keep domain semantics (source -> target).
-- Symmetric types are stored in canonical uuid order so the UNIQUE constraint
-- also rejects reversed duplicates; adapters normalize before insert.

CREATE TABLE memory_relationships (
  id                uuid PRIMARY KEY,
  source_memory_id  uuid        NOT NULL REFERENCES memories(id),
  target_memory_id  uuid        NOT NULL REFERENCES memories(id),
  type              text        NOT NULL
                    CHECK (type IN (
                      'part_of', 'related_to', 'depends_on', 'caused_by',
                      'solved_by', 'supersedes', 'contradicts', 'similar_to',
                      'references', 'continued_from'
                    )),
  origin            text        NOT NULL
                    CHECK (origin IN ('human', 'ai_suggested', 'system')),
  confidence        numeric(4,3) NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  note              text,
  created_at        timestamptz NOT NULL DEFAULT now(),
  CHECK (source_memory_id <> target_memory_id),
  UNIQUE (source_memory_id, target_memory_id, type),
  -- Canonical storage order for symmetric types makes duplicate/reversed
  -- symmetric edges impossible via the unique constraint above.
  CHECK (
    (type IN ('related_to', 'contradicts', 'similar_to')
      AND source_memory_id < target_memory_id)
    OR type IN ('part_of', 'depends_on', 'caused_by', 'solved_by',
                'supersedes', 'references', 'continued_from')
  )
);

CREATE INDEX idx_relationships_source ON memory_relationships(source_memory_id);
CREATE INDEX idx_relationships_target ON memory_relationships(target_memory_id);

-- Structural graph integrity that cannot be expressed declaratively:
-- directional types must not exist in both directions. This is a data
-- integrity guard, not business logic, which justifies the single trigger.
CREATE FUNCTION prevent_reverse_directional_relationship() RETURNS trigger AS $$
BEGIN
  IF NEW.type IN ('part_of', 'depends_on', 'caused_by', 'solved_by',
                  'supersedes', 'references', 'continued_from') THEN
    IF EXISTS (
      SELECT 1 FROM memory_relationships existing
      WHERE existing.source_memory_id = NEW.target_memory_id
        AND existing.target_memory_id = NEW.source_memory_id
        AND existing.type = NEW.type
    ) THEN
      RAISE EXCEPTION
        'reverse directional relationship % already exists between % and %',
        NEW.type, NEW.source_memory_id, NEW.target_memory_id;
    END IF;
  END IF;
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_relationship_no_reverse
  BEFORE INSERT OR UPDATE OF source_memory_id, target_memory_id, type
  ON memory_relationships
  FOR EACH ROW EXECUTE FUNCTION prevent_reverse_directional_relationship();
