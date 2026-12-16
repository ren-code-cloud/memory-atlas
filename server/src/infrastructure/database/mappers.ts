/**
 * Row <-> domain mapping (infrastructure concern only).
 * Timestamps: ISO strings in the domain, timestamptz in PostgreSQL.
 * Confidence: number in the domain, numeric(4,3) (returned as string) in PG.
 */
import type {
  Feature,
  Memory,
  MemoryRelationship,
  Project,
  RawRecord,
  Session,
} from '../../../../src/domain';

type Row = Record<string, unknown>;

export function toIso(value: unknown): string {
  return (value as Date).toISOString();
}

export function toIsoOrNull(value: unknown): string | undefined {
  return value === null || value === undefined ? undefined : toIso(value);
}

function toNumeric(value: unknown): number {
  return Number(value);
}

function optionalText(value: unknown): string | undefined {
  return value === null || value === undefined ? undefined : (value as string);
}

export function rowToProject(row: Row): Project {
  return {
    id: row.id as string,
    name: row.name as string,
    description: optionalText(row.description),
    status: row.status as Project['status'],
    createdAt: toIso(row.created_at),
    updatedAt: toIso(row.updated_at),
  };
}

export function rowToFeature(row: Row): Feature {
  return {
    id: row.id as string,
    projectId: row.project_id as string,
    name: row.name as string,
    description: optionalText(row.description),
    status: row.status as Feature['status'],
  };
}

export function rowToSession(row: Row): Session {
  return {
    id: row.id as string,
    projectId: (row.project_id as string | null) ?? null,
    title: row.title as string,
    kind: row.kind as Session['kind'],
    startedAt: toIso(row.started_at),
    endedAt: toIsoOrNull(row.ended_at),
    understandingStatus: row.understanding_status as Session['understandingStatus'],
    summary: optionalText(row.summary),
    originTool: optionalText(row.origin_tool),
  };
}

export function rowToRawRecord(row: Row): RawRecord {
  return {
    id: row.id as string,
    sessionId: row.session_id as string,
    sequence: row.sequence as number,
    kind: row.kind as RawRecord['kind'],
    author: row.author as RawRecord['author'],
    content: row.content as string,
    occurredAt: toIso(row.occurred_at),
  };
}

export function rowToMemory(
  row: Row,
  sources: Memory['sources'],
  tags: string[],
  featureIds: string[],
): Memory {
  return {
    id: row.id as string,
    type: row.type as Memory['type'],
    scope: row.scope as Memory['scope'],
    projectId: (row.project_id as string | null) ?? null,
    featureIds,
    title: row.title as string,
    content: row.content as string,
    summary: row.summary as string,
    importance: row.importance as Memory['importance'],
    confidence: toNumeric(row.confidence),
    status: row.status as Memory['status'],
    origin: row.origin as Memory['origin'],
    corpus: (row.corpus as Memory['corpus'] | undefined) ?? undefined,
    sources,
    tags,
    createdAt: toIso(row.created_at),
    updatedAt: toIso(row.updated_at),
    knowledgeEffectiveAt: toIsoOrNull(row.knowledge_effective_at),
  };
}

export function rowToRelationship(row: Row): MemoryRelationship {
  return {
    id: row.id as string,
    type: row.type as MemoryRelationship['type'],
    sourceMemoryId: row.source_memory_id as string,
    targetMemoryId: row.target_memory_id as string,
    origin: row.origin as MemoryRelationship['origin'],
    confidence: toNumeric(row.confidence),
    createdAt: toIso(row.created_at),
    note: optionalText(row.note),
  };
}
