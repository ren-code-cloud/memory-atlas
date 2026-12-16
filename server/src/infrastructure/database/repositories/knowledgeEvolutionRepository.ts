/**
 * PostgreSQL read adapter for Phase 13 knowledge-evolution analysis.
 *
 * READ ONLY by construction: this adapter exposes no write method of any kind,
 * so evolution analysis is structurally incapable of mutating canonical Memory,
 * its relationships, its lifecycle, or its embeddings.
 *
 * Every method is a single bounded, indexed query. Phase 13 must never degrade
 * into a corpus-wide cross product, so there is no unfiltered listing here:
 * callers must supply an explicit limit and, where relevant, a time or project
 * boundary.
 */
import type {
  KnowledgeEvolutionCandidateContext,
  KnowledgeEvolutionReadPort,
} from '../../../application/ports';
import type { RelationshipOrigin } from '../../../../../src/domain';
import { getPool } from '../connection';

/** Absolute ceiling applied to any caller-supplied limit. */
export const KNOWLEDGE_EVOLUTION_MAX_LIMIT = 200;

function bounded(limit: number): number {
  if (!Number.isFinite(limit) || limit < 1) return 1;
  return Math.min(Math.floor(limit), KNOWLEDGE_EVOLUTION_MAX_LIMIT);
}

export class PostgresKnowledgeEvolutionRepository implements KnowledgeEvolutionReadPort {
  /**
   * Origin is derived from Memory PROVENANCE (memory_sources), never from
   * createdAt. A creation date proves when the row was written, not which
   * session or records the knowledge came from.
   */
  async originFor(memoryId: string): Promise<{
    sessionId: string | null;
    sourceRecordIds: string[];
    occurredAt: string | null;
  }> {
    const { rows } = await getPool().query<{
      session_id: string | null;
      record_id: string | null;
      started_at: Date | null;
    }>(
      `SELECT s.session_id, s.record_id, sess.started_at
         FROM memory_sources s
         LEFT JOIN sessions sess ON sess.id = s.session_id
        WHERE s.memory_id = $1
          AND s.kind = 'raw_record'
          AND s.session_id IS NOT NULL
        ORDER BY s.role ASC, s.id ASC
        LIMIT $2`,
      [memoryId, KNOWLEDGE_EVOLUTION_MAX_LIMIT],
    );
    if (rows.length === 0) {
      return { sessionId: null, sourceRecordIds: [], occurredAt: null };
    }
    const sessionIds = new Set(rows.map((row) => row.session_id).filter((id): id is string => id !== null));
    // Multiple provenance sessions is a genuinely ambiguous origin; report the
    // single-session case only, so the caller can mark the rest 'unknown'.
    if (sessionIds.size !== 1) {
      return {
        sessionId: null,
        sourceRecordIds: rows.map((row) => row.record_id).filter((id): id is string => id !== null),
        occurredAt: null,
      };
    }
    return {
      sessionId: rows[0].session_id,
      sourceRecordIds: rows.map((row) => row.record_id).filter((id): id is string => id !== null),
      occurredAt: rows[0].started_at === null ? null : rows[0].started_at.toISOString(),
    };
  }

  async feedbackFor(memoryId: string): Promise<KnowledgeEvolutionCandidateContext['feedback']> {
    const { rows } = await getPool().query<{
      id: string;
      session_id: string;
      outcome: string;
      reuse_action: string;
      actor: string;
      note: string | null;
      applicability_status: string | null;
      created_at: Date;
    }>(
      `SELECT id, session_id, outcome, reuse_action, actor, note, applicability_status, created_at
         FROM memory_reuse_feedback
        WHERE memory_id = $1
        ORDER BY created_at ASC, id ASC
        LIMIT $2`,
      [memoryId, KNOWLEDGE_EVOLUTION_MAX_LIMIT],
    );
    return rows.map((row) => ({
      id: row.id,
      sessionId: row.session_id,
      outcome: row.outcome as KnowledgeEvolutionCandidateContext['feedback'][number]['outcome'],
      reuseAction: row.reuse_action as KnowledgeEvolutionCandidateContext['feedback'][number]['reuseAction'],
      actor: row.actor as KnowledgeEvolutionCandidateContext['feedback'][number]['actor'],
      ...(row.note !== null ? { note: row.note } : {}),
      ...(row.applicability_status !== null
        ? { applicabilityStatus: row.applicability_status as KnowledgeEvolutionCandidateContext['feedback'][number]['applicabilityStatus'] }
        : {}),
      createdAt: row.created_at.toISOString(),
    }));
  }

  /**
   * Later sessions, newest first. `afterIso` is the chronology boundary: an
   * event may only be a LATER event when the session starts at or after the
   * origin. A null boundary returns nothing rather than pretending chronology.
   *
   * Only sessions that actually produced canonical Memories are considered —
   * evolution is about knowledge, not about empty conversations.
   */
  async laterSessions(options: {
    afterIso: string | null;
    projectId: string | null;
    limit: number;
    corpus: 'canonical' | 'fixture' | 'all';
  }): Promise<Array<{ id: string; title: string; startedAt: string; projectId: string | null }>> {
    if (options.afterIso === null) return [];
    // Params are appended ONLY alongside the clause that references them.
    // A bound parameter that no clause uses is un-typeable in Postgres, so the
    // project/corpus branches must not reserve a slot they never fill.
    const clauses = ['s.started_at >= $1::timestamptz'];
    const params: unknown[] = [options.afterIso];

    if (options.projectId === null) {
      clauses.push('s.project_id IS NULL');
    } else {
      params.push(options.projectId);
      clauses.push(`s.project_id = $${params.length}::uuid`);
    }

    if (options.corpus !== 'all') {
      params.push(options.corpus);
      clauses.push(`COALESCE(m.corpus, 'canonical') = $${params.length}::text`);
    }

    params.push(bounded(options.limit));
    const limitParam = `$${params.length}`;

    const { rows } = await getPool().query<{ id: string; title: string; started_at: Date; project_id: string | null }>(
      `SELECT s.id, s.title, s.started_at, s.project_id
         FROM sessions s
         JOIN memory_sources ms ON ms.session_id = s.id
         JOIN memories m ON m.id = ms.memory_id
        WHERE ${clauses.join(' AND ')}
        GROUP BY s.id, s.title, s.started_at, s.project_id
        ORDER BY s.started_at DESC, s.id ASC
        LIMIT ${limitParam}`,
      params,
    );
    return rows.map((row) => ({
      id: row.id,
      title: row.title,
      startedAt: row.started_at.toISOString(),
      projectId: row.project_id,
    }));
  }

  /**
   * Resolves metadata for an explicit session id set. A session that reused
   * knowledge may have produced no Memory of its own, so it is absent from
   * `laterSessions`; the reuse evidence itself is what admits it here.
   */
  async sessionsByIds(
    sessionIds: string[],
    limit: number,
  ): Promise<Array<{ id: string; title: string; startedAt: string; projectId: string | null }>> {
    if (sessionIds.length === 0) return [];
    const { rows } = await getPool().query<{ id: string; title: string; started_at: Date; project_id: string | null }>(
      `SELECT s.id, s.title, s.started_at, s.project_id
         FROM sessions s
        WHERE s.id = ANY($1::uuid[])
        ORDER BY s.started_at ASC, s.id ASC
        LIMIT $2`,
      [sessionIds, bounded(limit)],
    );
    return rows.map((row) => ({
      id: row.id,
      title: row.title,
      startedAt: row.started_at.toISOString(),
      projectId: row.project_id,
    }));
  }

  /**
   * Sessions where this Memory id was actually delivered, per the capture
   * archive's delivered-reference-context marker. This is the strongest
   * available EXPOSURE evidence — and exposure is explicitly NOT reuse.
   */
  async deliverySessions(memoryId: string, limit: number): Promise<Array<{ sessionId: string; recordId: string; occurredAt: string }>> {
    const { rows } = await getPool().query<{ id: string; session_id: string; occurred_at: Date }>(
      `SELECT r.id, r.session_id, r.occurred_at
         FROM raw_records r
        WHERE r.author = 'system'
          AND r.content LIKE '%' || $1 || '%'
          AND r.content ILIKE '%delivered%'
        ORDER BY r.occurred_at ASC, r.id ASC
        LIMIT $2`,
      [memoryId, bounded(limit)],
    );
    return rows.map((row) => ({
      sessionId: row.session_id,
      recordId: row.id,
      occurredAt: row.occurred_at.toISOString(),
    }));
  }

  async decisionsFor(memoryId: string): Promise<Array<{ id: string; sessionId: string; decision: string; actor: string; createdAt: string }>> {
    const { rows } = await getPool().query<{ id: string; session_id: string; decision: string; actor: string; created_at: Date }>(
      `SELECT id, session_id, decision, actor, created_at
         FROM memory_decisions
        WHERE memory_id = $1 AND session_id IS NOT NULL
        ORDER BY created_at ASC, id ASC
        LIMIT $2`,
      [memoryId, KNOWLEDGE_EVOLUTION_MAX_LIMIT],
    );
    return rows.map((row) => ({
      id: row.id,
      sessionId: row.session_id,
      decision: row.decision,
      actor: row.actor,
      createdAt: row.created_at.toISOString(),
    }));
  }

  async relationshipsFor(memoryId: string): Promise<Array<{
    id: string;
    type: string;
    direction: 'outgoing' | 'incoming';
    otherMemoryId: string;
    origin: RelationshipOrigin;
    createdAt: string;
  }>> {
    const { rows } = await getPool().query<{
      id: string; type: string; source_memory_id: string; target_memory_id: string;
      origin: string; created_at: Date;
    }>(
      `SELECT id, type, source_memory_id, target_memory_id, origin, created_at
         FROM memory_relationships
        WHERE source_memory_id = $1 OR target_memory_id = $1
        ORDER BY created_at ASC, id ASC
        LIMIT $2`,
      [memoryId, KNOWLEDGE_EVOLUTION_MAX_LIMIT],
    );
    return rows.map((row) => ({
      id: row.id,
      type: row.type,
      direction: row.source_memory_id === memoryId ? ('outgoing' as const) : ('incoming' as const),
      otherMemoryId: row.source_memory_id === memoryId ? row.target_memory_id : row.source_memory_id,
      origin: row.origin as RelationshipOrigin,
      createdAt: row.created_at.toISOString(),
    }));
  }
}
