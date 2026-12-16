import type { Pool, PoolClient } from 'pg';
import type { Memory, MemorySource, ProjectId } from '../../../../../src/domain';
// Canonical tag normalization is re-exported for repository consumers.
export { normalizeTag } from '../../../../../src/domain';
import { normalizeTag } from '../../../../../src/domain';
import type {
  EmbeddingSearchFilter,
  LexicalSearchHit,
  LexicalSearchQuery,
  MemoryDecisionRecord,
  MemoryRepository,
} from '../../../application/ports';
import { ConflictError } from '../../../application/errors';
import { getPool } from '../connection';
import { rowToMemory } from '../mappers';
import { generateUuid7 } from '../../uuid7';

async function ensureTagIds(client: PoolClient, tags: string[]): Promise<Map<string, string>> {
  const ids = new Map<string, string>();
  for (const rawTag of tags) {
    const name = normalizeTag(rawTag);
    if (ids.has(name)) continue;
    const result = await client.query<{ id: string }>(
      `INSERT INTO tags (id, name) VALUES ($1, $2)
       ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name
       RETURNING id`,
      [generateUuid7(), name],
    );
    ids.set(name, result.rows[0].id);
  }
  return ids;
}

export class PostgresMemoryRepository implements MemoryRepository {
  async save(memory: Memory): Promise<void> {
    const pool = getPool();
    const client = await pool.connect();
    try {
      await client.query('BEGIN');
      await insertMemoryAggregate(client, memory);
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async saveWithDecision(memory: Memory, decision: MemoryDecisionRecord): Promise<MemoryDecisionRecord> {
    if (decision.decision !== 'approved' || decision.actor !== 'human' || decision.memoryId !== memory.id) {
      throw new ConflictError('atomic Memory approval requires a human approved decision bound to the Memory');
    }
    if (memory.status !== 'active' || (memory.corpus ?? 'canonical') !== 'canonical') {
      throw new ConflictError('atomic Memory approval requires an active canonical Memory');
    }
    const pool = getPool();
    const client = await pool.connect();
    try {
      await client.query('BEGIN');
      const existing = await loadMemory(client, memory.id);
      if (existing) {
        if (!equivalentMemory(existing, memory)) {
          throw new ConflictError(`Memory "${memory.id}" already exists with different content`);
        }
      } else {
        await insertMemoryAggregate(client, memory);
      }
      let proposalAdvanced = false;
      if (decision.externalRef !== undefined && decision.proposalVersion !== undefined) {
        const advanced = await client.query(
          `UPDATE memory_decisions
           SET decision = 'approved', note = $4, memory_id = $5, decided_at = $6
           WHERE external_ref = $1 AND candidate_id = $2 AND proposal_version = $3
             AND decision = 'pending' AND actor = 'human' AND proposal_json IS NOT NULL
           RETURNING id`,
          [decision.externalRef, decision.candidateId, decision.proposalVersion,
            decision.note ?? null, decision.memoryId, decision.decidedAt ?? new Date().toISOString()],
        );
        if (advanced.rowCount !== 1) {
          throw new ConflictError('durable proposal is no longer pending at the approved version');
        }
        proposalAdvanced = true;
      }
      if (!proposalAdvanced) await insertDecision(client, decision);
      await client.query('COMMIT');
      return decision;
    } catch (error) {
      await client.query('ROLLBACK');
      if (isUniqueViolation(error) || error instanceof ConflictError) {
        const existing = await findDecisionForMemory(client, decision);
        if (existing) {
          if (!existing.memoryId || existing.memoryId !== decision.memoryId) {
            throw new ConflictError('decision identity resolved to a different Memory');
          }
          const existingMemory = await loadMemory(client, existing.memoryId);
          if (!existingMemory || !equivalentMemory(existingMemory, memory)) {
            throw new ConflictError('candidate already has a different approved Memory');
          }
          return existing;
        }
      }
      throw error;
    } finally {
      client.release();
    }
  }

  async getById(id: string): Promise<Memory | null> {
    const pool = getPool();
    const memoryResult = await pool.query('SELECT * FROM memories WHERE id = $1', [id]);
    const row = memoryResult.rows[0];
    if (!row) return null;

    const [sources, tags, features] = await Promise.all([
      pool.query('SELECT * FROM memory_sources WHERE memory_id = $1 ORDER BY created_at', [id]),
      pool.query(
        `SELECT t.name FROM tags t
         JOIN memory_tags mt ON mt.tag_id = t.id
         WHERE mt.memory_id = $1 ORDER BY t.name`,
        [id],
      ),
      pool.query('SELECT feature_id FROM memory_features WHERE memory_id = $1', [id]),
    ]);

    return rowToMemory(
      row,
      sources.rows.map((sourceRow): MemorySource => ({
        id: sourceRow.id,
        kind: sourceRow.kind,
        role: sourceRow.role,
        sessionId: sourceRow.session_id ?? undefined,
        recordId: sourceRow.record_id ?? undefined,
        externalRef: sourceRow.external_ref ?? undefined,
        excerpt: sourceRow.excerpt ?? undefined,
        note: sourceRow.note ?? undefined,
      })),
      tags.rows.map((tagRow) => tagRow.name as string),
      features.rows.map((featureRow) => featureRow.feature_id as string),
    );
  }

  async listByProject(projectId: ProjectId | null): Promise<Memory[]> {
    // Keep full aggregate hydration for the listing contract.
    const pool = getPool();
    const { rows } = await pool.query<{ id: string }>(
      projectId === null
        ? "SELECT id FROM memories WHERE scope = 'global' ORDER BY created_at"
        : 'SELECT id FROM memories WHERE project_id = $1 ORDER BY created_at',
      projectId === null ? [] : [projectId],
    );
    const memories: Memory[] = [];
    for (const { id } of rows) {
      const memory = await this.getById(id);
      if (memory) memories.push(memory);
    }
    return memories;
  }

  async listByTag(normalizedTag: string): Promise<Memory[]> {
    const pool = getPool();
    const { rows } = await pool.query<{ id: string }>(
      `SELECT m.id FROM memories m
       JOIN memory_tags mt ON mt.memory_id = m.id
       JOIN tags t ON t.id = mt.tag_id
       WHERE t.name = $1
       ORDER BY m.created_at`,
      [normalizedTag],
    );
    const memories: Memory[] = [];
    for (const { id } of rows) {
      const memory = await this.getById(id);
      if (memory) memories.push(memory);
    }
    return memories;
  }

  async listBySession(sessionId: string): Promise<Memory[]> {
    const pool = getPool();
    const { rows } = await pool.query<{ id: string }>(
      `SELECT DISTINCT m.id, m.created_at FROM memories m
       JOIN memory_sources s ON s.memory_id = m.id
       WHERE s.session_id = $1
       ORDER BY m.created_at`,
      [sessionId],
    );
    const memories: Memory[] = [];
    for (const { id } of rows) {
      const memory = await this.getById(id);
      if (memory) memories.push(memory);
    }
    return memories;
  }

  async getByIds(ids: string[]): Promise<Memory[]> {
    // Batched aggregate hydration for search candidate windows.
    const unique = [...new Set(ids)];
    if (unique.length === 0) return [];
    const pool = getPool();
    const [memoryResult, sourceResult, tagResult, featureResult] = await Promise.all([
      pool.query('SELECT * FROM memories WHERE id = ANY($1::uuid[])', [unique]),
      pool.query(
        'SELECT * FROM memory_sources WHERE memory_id = ANY($1::uuid[]) ORDER BY created_at',
        [unique],
      ),
      pool.query(
        `SELECT mt.memory_id, t.name FROM memory_tags mt
         JOIN tags t ON t.id = mt.tag_id
         WHERE mt.memory_id = ANY($1::uuid[]) ORDER BY t.name`,
        [unique],
      ),
      pool.query(
        'SELECT memory_id, feature_id FROM memory_features WHERE memory_id = ANY($1::uuid[])',
        [unique],
      ),
    ]);

    const sourcesByMemory = new Map<string, MemorySource[]>();
    for (const row of sourceResult.rows) {
      const memoryId = row.memory_id as string;
      const sources = sourcesByMemory.get(memoryId) ?? [];
      sources.push({
        id: row.id,
        kind: row.kind,
        role: row.role,
        sessionId: row.session_id ?? undefined,
        recordId: row.record_id ?? undefined,
        externalRef: row.external_ref ?? undefined,
        excerpt: row.excerpt ?? undefined,
        note: row.note ?? undefined,
      });
      sourcesByMemory.set(memoryId, sources);
    }
    const tagsByMemory = new Map<string, string[]>();
    for (const row of tagResult.rows) {
      const memoryId = row.memory_id as string;
      const tags = tagsByMemory.get(memoryId) ?? [];
      tags.push(row.name as string);
      tagsByMemory.set(memoryId, tags);
    }
    const featuresByMemory = new Map<string, string[]>();
    for (const row of featureResult.rows) {
      const memoryId = row.memory_id as string;
      const features = featuresByMemory.get(memoryId) ?? [];
      features.push(row.feature_id as string);
      featuresByMemory.set(memoryId, features);
    }

    const byId = new Map(
      memoryResult.rows.map((row) => [
        row.id as string,
        rowToMemory(
          row,
          sourcesByMemory.get(row.id as string) ?? [],
          tagsByMemory.get(row.id as string) ?? [],
          featuresByMemory.get(row.id as string) ?? [],
        ),
      ]),
    );
    return unique.flatMap((id) => {
      const memory = byId.get(id);
      return memory ? [memory] : [];
    });
  }

  async searchLexical(
    query: LexicalSearchQuery,
    filter: EmbeddingSearchFilter,
    limit: number,
  ): Promise<LexicalSearchHit[]> {
    // SQL pushdown keeps filters ahead of ordering and limit.
    // ILIKE pattern metacharacters in user input are escaped app-side; the
    // exact-title tier compares normalized text directly (no pattern chars).
    const phrase = query.phrase.trim();
    if (phrase.length === 0 || limit < 1) return [];
    const likePattern = `%${escapeLike(phrase)}%`;

    const params: unknown[] = [phrase.toLowerCase(), likePattern, query.tokens];
    let next = 4;
    const bind = (value: unknown): string => {
      params.push(value);
      return `$${next++}`;
    };

    const clauses: string[] = [`m.status = ANY(${bind(filter.statuses)})`];
    if (filter.projectId !== undefined) {
      clauses.push(filter.projectId === null
        ? 'm.project_id IS NULL'
        : `m.project_id = ${bind(filter.projectId)}`);
    }
    if (filter.scope !== undefined) clauses.push(`m.scope = ${bind(filter.scope)}`);
    if (filter.type !== undefined) clauses.push(`m.type = ${bind(filter.type)}`);
    if (filter.corpus !== undefined && filter.corpus !== 'all') {
      clauses.push(`m.corpus = ${bind(filter.corpus)}`);
    }
    if (filter.tag !== undefined) {
      const tagParam = bind(filter.tag);
      clauses.push(
        `EXISTS (SELECT 1 FROM memory_tags mt JOIN tags t ON t.id = mt.tag_id
          WHERE mt.memory_id = m.id AND t.name = ${tagParam})`,
      );
    }
    const tokensParam = '$3'; // tokens array is always bound at position 3

    // Score tiers are documented on the port. The lateral subquery computes
    // the score once so WHERE/ORDER share one definition.
    const sql = `
      SELECT cand.*
      FROM (
        SELECT m.id AS memory_id,
               m.created_at AS created_at,
               m.knowledge_effective_at AS knowledge_effective_at,
               (CASE
                  WHEN lower(btrim(m.title)) = $1 THEN 40
                  WHEN m.title ILIKE $2 ESCAPE '\\' THEN 20
                  ELSE 0
                END)
              + 6 * (SELECT count(*) FROM unnest(${tokensParam}::text[]) AS tk(token)
                     WHERE strpos(lower(m.title), tk.token) > 0)
              + 4 * (SELECT count(*) FROM unnest(${tokensParam}::text[]) AS tk(token)
                     WHERE EXISTS (
                       SELECT 1 FROM memory_tags mt JOIN tags t ON t.id = mt.tag_id
                       WHERE mt.memory_id = m.id AND strpos(t.name, tk.token) > 0))
              + 2 * (SELECT count(*) FROM unnest(${tokensParam}::text[]) AS tk(token)
                     WHERE strpos(lower(m.summary), tk.token) > 0) AS score,
               (lower(btrim(m.title)) = $1) AS exact_title
        FROM memories m
        WHERE ${clauses.join(' AND ')}
      ) cand
      WHERE cand.score > 0
      ORDER BY cand.score DESC,
               COALESCE(cand.knowledge_effective_at, cand.created_at) DESC,
               cand.memory_id ASC
      LIMIT ${bind(limit)}`;

    const { rows } = await getPool().query(sql, params);
    return rows.map((row) => ({
      memoryId: row.memory_id as string,
      score: Number(row.score),
      exactTitle: Boolean(row.exact_title),
    }));
  }

  async setLifecycleStatus(id: string, status: Memory['status']): Promise<void> {
    const result = await getPool().query(
      "UPDATE memories SET status = $2, updated_at = now() WHERE id = $1",
      [id, status],
    );
    if (result.rowCount === 0) throw new Error(`Unknown memory: ${id}`);
  }
}

async function insertMemoryAggregate(client: PoolClient, memory: Memory): Promise<void> {
  await client.query(
    `INSERT INTO memories
       (id, type, scope, project_id, title, content, summary,
        importance, confidence, status, origin, corpus, created_at, updated_at, knowledge_effective_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)`,
    [memory.id, memory.type, memory.scope, memory.projectId, memory.title,
      memory.content, memory.summary, memory.importance, memory.confidence,
      memory.status, memory.origin, memory.corpus ?? 'canonical',
      memory.createdAt, memory.updatedAt,
      memory.knowledgeEffectiveAt ?? null],
  );

  for (const source of memory.sources) {
    await insertSource(client, memory.id, source);
  }

  if (memory.tags.length > 0) {
    const tagIds = await ensureTagIds(client, memory.tags);
    for (const tagId of tagIds.values()) {
      await client.query(
        'INSERT INTO memory_tags (memory_id, tag_id) VALUES ($1, $2)',
        [memory.id, tagId],
      );
    }
  }

  for (const featureId of memory.featureIds) {
    await client.query(
      'INSERT INTO memory_features (memory_id, feature_id) VALUES ($1, $2)',
      [memory.id, featureId],
    );
  }
}

async function insertDecision(client: PoolClient, decision: MemoryDecisionRecord): Promise<void> {
  await client.query(
    `INSERT INTO memory_decisions
       (id, candidate_id, session_id, external_ref, decision, actor, note, memory_id,
        proposal_json, proposal_context, proposal_version, presented_at, decided_at, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10::jsonb, $11, $12, $13, $14)`,
    [decision.id, decision.candidateId, decision.sessionId ?? null, decision.externalRef ?? null,
      decision.decision, decision.actor, decision.note ?? null, decision.memoryId ?? null,
      decision.proposal === undefined ? null : JSON.stringify(decision.proposal),
      decision.proposalContext === undefined ? null : JSON.stringify(decision.proposalContext),
      decision.proposalVersion ?? null, decision.presentedAt ?? null, decision.decidedAt ?? null,
      decision.createdAt],
  );
}

async function findDecisionForMemory(
  client: Pool | PoolClient,
  decision: MemoryDecisionRecord,
): Promise<MemoryDecisionRecord | null> {
  const { rows } = await client.query(
    `SELECT id, candidate_id, session_id, external_ref, decision, actor, note, memory_id, created_at
     FROM memory_decisions
     WHERE candidate_id = $1 AND decision = $2 AND actor = $3
       AND session_id IS NOT DISTINCT FROM $4::uuid
       AND external_ref IS NOT DISTINCT FROM $5::text`,
    [decision.candidateId, decision.decision, decision.actor, decision.sessionId ?? null, decision.externalRef ?? null],
  );
  const row = rows[0];
  return row ? {
    id: row.id as string,
    candidateId: row.candidate_id as string,
    ...(row.session_id === null ? {} : { sessionId: row.session_id as string }),
    ...(row.external_ref === null ? {} : { externalRef: row.external_ref as string }),
    decision: row.decision as MemoryDecisionRecord['decision'],
    actor: row.actor as MemoryDecisionRecord['actor'],
    note: (row.note as string | null) ?? undefined,
    memoryId: (row.memory_id as string | null) ?? undefined,
    createdAt: (row.created_at as Date).toISOString(),
  } : null;
}

async function loadMemory(client: PoolClient, id: string): Promise<Memory | null> {
  const memoryResult = await client.query('SELECT * FROM memories WHERE id = $1', [id]);
  const row = memoryResult.rows[0];
  if (!row) return null;
  const sources = await client.query('SELECT * FROM memory_sources WHERE memory_id = $1 ORDER BY created_at', [id]);
  const tags = await client.query(
    `SELECT t.name FROM tags t
     JOIN memory_tags mt ON mt.tag_id = t.id
     WHERE mt.memory_id = $1 ORDER BY t.name`,
    [id],
  );
  const features = await client.query('SELECT feature_id FROM memory_features WHERE memory_id = $1', [id]);
  return rowToMemory(
    row,
    sources.rows.map((sourceRow): MemorySource => ({
      id: sourceRow.id,
      kind: sourceRow.kind,
      role: sourceRow.role,
      sessionId: sourceRow.session_id ?? undefined,
      recordId: sourceRow.record_id ?? undefined,
      externalRef: sourceRow.external_ref ?? undefined,
      excerpt: sourceRow.excerpt ?? undefined,
      note: sourceRow.note ?? undefined,
    })),
    tags.rows.map((tagRow) => tagRow.name as string),
    features.rows.map((featureRow) => featureRow.feature_id as string),
  );
}

function equivalentMemory(left: Memory, right: Memory): boolean {
  return JSON.stringify(canonicalMemory(left)) === JSON.stringify(canonicalMemory(right));
}

function canonicalMemory(memory: Memory): Record<string, unknown> {
  return {
    id: memory.id,
    type: memory.type,
    scope: memory.scope,
    projectId: memory.projectId,
    featureIds: [...memory.featureIds].sort(),
    title: memory.title,
    content: memory.content,
    summary: memory.summary,
    importance: memory.importance,
    confidence: memory.confidence,
    status: memory.status,
    origin: memory.origin,
    corpus: memory.corpus ?? 'canonical',
    sources: [...memory.sources].sort((a, b) => a.id.localeCompare(b.id)),
    tags: [...new Set(memory.tags.map(normalizeTag))].sort(),
    createdAt: memory.createdAt,
    updatedAt: memory.updatedAt,
    knowledgeEffectiveAt: memory.knowledgeEffectiveAt ?? null,
  };
}

function isUniqueViolation(error: unknown): boolean {
  return typeof error === 'object' && error !== null &&
    (error as { code?: unknown }).code === '23505';
}

/** Escapes LIKE/ILIKE metacharacters so user input is matched literally. */
function escapeLike(value: string): string {
  return value.replace(/[\\%_]/g, (char) => `\\${char}`);
}

async function insertSource(
  client: import('pg').PoolClient,
  memoryId: string,
  source: MemorySource,
): Promise<void> {
  if (source.kind === 'raw_record' && !(source.sessionId && source.recordId)) {
    throw new Error(`raw_record source ${source.id} requires sessionId and recordId`);
  }
  if (source.kind === 'external' && !source.externalRef) {
    throw new Error(`external source ${source.id} requires externalRef`);
  }
  await client.query(
    `INSERT INTO memory_sources
       (id, memory_id, kind, role, session_id, record_id, external_ref, excerpt, note)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)`,
    [source.id, memoryId, source.kind, source.role,
      source.sessionId ?? null, source.recordId ?? null,
      source.externalRef ?? null, source.excerpt ?? null, source.note ?? null],
  );
}
