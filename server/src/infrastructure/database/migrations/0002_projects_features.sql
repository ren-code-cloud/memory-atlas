-- Migration 0002: Projects and Features
-- Maps the Phase 2 domain entities Project and Feature.
-- IDs are application-generated UUIDv7 (see server/src/infrastructure/uuid7.ts).

CREATE TABLE projects (
  id          uuid PRIMARY KEY,
  name        text        NOT NULL CHECK (length(btrim(name)) > 0),
  description text,
  status      text        NOT NULL DEFAULT 'active'
              CHECK (status IN ('active', 'completed', 'archived')),
  created_at  timestamptz NOT NULL DEFAULT now(),
  updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE features (
  id          uuid PRIMARY KEY,
  project_id  uuid        NOT NULL REFERENCES projects(id),
  name        text        NOT NULL CHECK (length(btrim(name)) > 0),
  description text,
  status      text        NOT NULL DEFAULT 'active'
              CHECK (status IN ('active', 'completed', 'archived'))
);

CREATE INDEX idx_features_project ON features(project_id);
