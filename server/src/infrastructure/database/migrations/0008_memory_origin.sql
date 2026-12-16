-- Migration 0008: Memory origin (Phase 5)
-- Authorship provenance per docs/backend/PHASE5-READINESS.md §8.
-- Additive with a safe default: all pre-existing memories are human-authored;
-- no historical data is rewritten. AI-extracted memories explicitly carry
-- 'ai_extraction'.

ALTER TABLE memories
  ADD COLUMN origin text NOT NULL DEFAULT 'human'
  CHECK (origin IN ('human', 'ai_extraction'));
