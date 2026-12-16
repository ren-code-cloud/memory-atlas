-- Allow human memory decisions to cite sessions retained by an external agent.
-- These rows carry a stable external reference and never require raw transcript
-- rows or a Session row in the Memory Atlas archive.
ALTER TABLE memory_decisions
  ALTER COLUMN session_id DROP NOT NULL,
  ADD COLUMN external_ref text;

ALTER TABLE memory_decisions
  ADD CONSTRAINT memory_decisions_one_source_check
  CHECK (
    (session_id IS NOT NULL AND external_ref IS NULL)
    OR (session_id IS NULL AND external_ref IS NOT NULL AND length(btrim(external_ref)) > 0)
  );

CREATE INDEX idx_memory_decisions_external_ref
  ON memory_decisions(external_ref)
  WHERE external_ref IS NOT NULL;
