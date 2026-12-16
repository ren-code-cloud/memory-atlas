/**
 * PostgreSQL read adapter for the Phase 15 knowledge graph.
 *
 * READ ONLY by construction: this adapter exposes no write method, so graph
 * intelligence is structurally incapable of creating or mutating a Memory,
 * relationship, decision, or feedback row.
 *
 * Every method is bounded. The graph is derived on demand from current stored
 * data, so it can never serve stale state and needs no cache invalidation.
 */
import type { KnowledgeGraphReadPort } from '../../../application/ports';
import type { Memory } from '../../../../../src/domain';
import { getPool } from '../connection';
import { KnowledgeEvolutionService } from '../../../application/services/knowledgeEvolutionService';
import type { MemoryAtlasStore } from '../../../application/ports';

/** Node payload shape shared by the repository and the graph service. */
type HydratedMemory = Awaited<ReturnType<KnowledgeGraphReadPort['hydrate']>>[number];

export const GRAPH_READ_MAX_LIMIT = 200;

function bounded(limit: number): number {
  if (!Number.isFinite(limit) || limit < 1) return 1;
  return Math.min(Math.floor(limit), GRAPH_READ_MAX_LIMIT);
}

export class PostgresKnowledgeGraphRepository implements KnowledgeGraphReadPort {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly evolution: KnowledgeEvolutionService,
  ) {}

  /** Phase 8 relationships incident to a Memory, both directions. */
  async neighbors(memoryId: string, limit: number): Promise<Array<{
    relationshipId: string;
    type: string;
    fromId: string;
    toId: string;
    otherId: string;
    origin: string;
    confidence: number;
    createdAt: string;
  }>> {
    const { rows } = await getPool().query<{
      id: string; type: string; source_memory_id: string; target_memory_id: string;
      origin: string; confidence: string; created_at: Date;
    }>(
      `SELECT id, type, source_memory_id, target_memory_id, origin, confidence, created_at
         FROM memory_relationships
        WHERE source_memory_id = $1 OR target_memory_id = $1
        ORDER BY created_at ASC, id ASC
        LIMIT $2`,
      [memoryId, bounded(limit)],
    );
    return rows.map((row) => ({
      relationshipId: row.id,
      type: row.type,
      fromId: row.source_memory_id,
      toId: row.target_memory_id,
      otherId: row.source_memory_id === memoryId ? row.target_memory_id : row.source_memory_id,
      origin: row.origin,
      confidence: Number(row.confidence),
      createdAt: row.created_at.toISOString(),
    }));
  }

  /**
   * Phase 13 temporal edges. Uses the real evolution service, so graph lineage
   * uses exactly the same evidence rules (and the same conflict labelling) as
   * the rest of the system.
   */
  async evolutionEdges(memoryId: string, limit: number): Promise<Array<{
    eventType: string;
    fromId: string;
    toId: string | null;
    observedAt: string | null;
    evidence: Array<{ kind: string; id: string; detail: string }>;
    detail: string;
  }>> {
    const result = await this.evolution.analyze(memoryId, {
      corpus: 'canonical',
      laterSessionLimit: 10,
      providerEnabled: false,
    });
    return result.events.slice(0, bounded(limit)).map((event) => ({
      eventType: event.eventType,
      fromId: memoryId,
      toId: event.targetMemoryId,
      observedAt: event.observedAt,
      // Every evidence KIND the event actually used, not just record ids — a
      // lifecycle-governed supersession or a feedback-proven reuse keeps its proof.
      evidence: event.evidence.map((entry) => ({
        kind: entry.kind,
        id: entry.relatedMemoryId ?? (entry.sessionId !== '' ? entry.sessionId : (entry.sourceRecordIds[0] ?? memoryId)),
        detail: entry.detail,
      })),
      detail: event.explanation.slice(0, 240),
    }));
  }

  /** Hydrates node payloads plus real provenance (source + session ids). */
  async hydrate(memoryIds: string[], limit: number): Promise<HydratedMemory[]> {
    const ids = memoryIds.slice(0, bounded(limit));
    if (ids.length === 0) return [];
    const { rows } = await getPool().query<{
      id: string; title: string; summary: string; type: string; tags: string[] | null;
      status: string; project_id: string | null; corpus: string | null; created_at: Date;
      source_count: string; session_ids: string[] | null;
    }>(
      `SELECT m.id, m.title, m.summary, m.type, m.status, m.project_id,
              m.corpus, m.created_at,
              (SELECT array_agg(t.name ORDER BY t.name)
                 FROM tags t JOIN memory_tags mt ON mt.tag_id = t.id
                WHERE mt.memory_id = m.id) AS tags,
              (SELECT count(*)::int FROM memory_sources s WHERE s.memory_id = m.id) AS source_count,
              (SELECT array_agg(DISTINCT s.session_id) FROM memory_sources s
                WHERE s.memory_id = m.id AND s.session_id IS NOT NULL) AS session_ids
         FROM memories m
        WHERE m.id = ANY($1::uuid[])
        ORDER BY m.id ASC`,
      [ids],
    );
    return rows.map((row) => ({
      id: row.id,
      title: row.title,
      summary: row.summary,
      type: row.type as Memory['type'],
      tags: row.tags ?? [],
      status: row.status as Memory['status'],
      projectId: row.project_id,
      corpus: (row.corpus ?? 'canonical') as Memory['corpus'],
      sourceCount: Number(row.source_count),
      sessionIds: row.session_ids ?? [],
      createdAt: row.created_at.toISOString(),
    }));
  }

  async hydrateSessions(sessionIds: string[], limit: number): Promise<Array<{
    id: string;
    title: string;
    startedAt: string;
    projectId: string | null;
  }>> {
    const ids = sessionIds.slice(0, bounded(limit));
    if (ids.length === 0) return [];
    const sessions = await Promise.all(ids.map(async (id) => this.store.sessions.getById(id)));
    return sessions
      .filter((session): session is NonNullable<typeof session> => session !== null)
      .map((session) => ({
        id: session.id,
        title: session.title,
        startedAt: session.startedAt,
        projectId: session.projectId,
      }));
  }
}
