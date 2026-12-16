-- Migration 0001: Extensions
-- pgvector is enabled now so the future embedding phase only needs to create
-- its own tables; the domain tables remain vector-free by design.
CREATE EXTENSION IF NOT EXISTS vector;
