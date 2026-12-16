-- Migration 0005: Tags (Stage 3.7)
-- Lightweight normalized classification, NOT a Concept entity.
-- Normalization contract (application layer enforces, database defends):
--   trimmed, lowercased, internal whitespace collapsed to single spaces.
-- The `tags` table is the promotion seam for a future first-class Concept:
-- adding columns/relations here later requires no rewrite of memory persistence.

CREATE TABLE tags (
  id   uuid PRIMARY KEY,
  name text NOT NULL UNIQUE
       CHECK (name = lower(btrim(name)) AND length(name) > 0 AND name NOT LIKE '%  %')
);

CREATE TABLE memory_tags (
  memory_id uuid NOT NULL REFERENCES memories(id),
  tag_id    uuid NOT NULL REFERENCES tags(id),
  PRIMARY KEY (memory_id, tag_id)
);

CREATE INDEX idx_memory_tags_tag ON memory_tags(tag_id);
