-- Migration 0011: Memory corpus governance (Phase 7)
-- Adds the smallest explicit provenance distinction the domain cannot derive:
-- 'canonical' (genuine reusable engineering knowledge) vs 'fixture' (test /
-- validation / probe data). Existing fields cannot express this: origin is
-- authorship (human vs ai_extraction), not governance, and human_entry sources
-- carry no session linkage, so fixture origin cannot be derived safely.
-- The state is durable business state: it survives restarts and cannot remain
-- derived. Marking is reversible governance action — NOTHING is deleted.
--
-- Normal production retrieval and delivery default to corpus = 'canonical';
-- validation/test tooling may explicitly opt into the fixture corpus.
-- Existing rows default to 'canonical' (safe additive default, mirroring
-- migration 0008's origin backfill); existing fixture rows are marked by the
-- documented governance inventory (scripts/corpus-governance.ts), never by
-- silent deletion.

ALTER TABLE memories
  ADD COLUMN corpus text NOT NULL DEFAULT 'canonical'
  CHECK (corpus IN ('canonical', 'fixture'));

CREATE INDEX idx_memories_corpus ON memories(corpus);
