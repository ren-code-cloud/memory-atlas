-- Migration 0009: Memory embeddings (Phase 6)
-- Derived-data side table per docs/backend/PHASE6-READINESS.md §8.
-- Purely additive: no domain table changes, no existing rows touched.
-- The canonical Memory remains the sole source of truth; embeddings are
-- provider/model-scoped projections keyed by (memory_id, provider, model).
--
-- Dimension strategy: pgvector fixes dimensions per column at DDL time, so the
-- dimension is FIXED here at 768 (matches the recommended local default
-- nomic-embed-text and the deterministic mock provider). A different-dimension
-- model requires a NEW additive migration, never an in-place resize. The dim
-- column + CHECK keeps that decision machine-verified.
--
-- FK is RESTRICT by default (house style): referenced memories cannot silently
-- vanish while their derived vectors exist. Embedding rows are lifecycle-
-- independent on purpose — superseded/invalidated/archived memories keep their
-- vectors; retrieval filters by live status at query time.

CREATE TABLE memory_embeddings (
  id          uuid        PRIMARY KEY,
  memory_id   uuid        NOT NULL REFERENCES memories(id),
  provider    text        NOT NULL CHECK (length(btrim(provider)) > 0),
  model       text        NOT NULL CHECK (length(btrim(model)) > 0),
  dim         integer     NOT NULL CHECK (dim = 768),
  embedding   vector(768) NOT NULL,
  input_hash  text        NOT NULL CHECK (length(btrim(input_hash)) > 0),
  embedded_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (memory_id, provider, model)
);

-- Cosine similarity search (operator <=> via vector_cosine_ops).
CREATE INDEX idx_memory_embeddings_hnsw
  ON memory_embeddings USING hnsw (embedding vector_cosine_ops);
