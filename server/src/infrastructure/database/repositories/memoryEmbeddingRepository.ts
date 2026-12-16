/** PostgreSQL/pgvector adapter for derived Memory embeddings. */
import type {
  EmbeddingSearchFilter,
  EmbeddingSearchHit,
  MemoryEmbeddingRecord,
  MemoryEmbeddingRepository,
} from '../../../application/ports';
import { getPool } from '../connection';
import { generateUuid7 } from '../../uuid7';

/** pgvector text literal: '[0.1,0.2,...]' — arrays are never sent via pg array encoding. */
function toVectorLiteral(vector: number[]): string {
  return `[${vector.join(',')}]`;
}

export class PostgresMemoryEmbeddingRepository implements MemoryEmbeddingRepository {
  async upsert(record: MemoryEmbeddingRecord): Promise<void> {
    // Row ids are infrastructure bookkeeping (house style: app-generated
    // UUIDv7); identity/idempotency is carried by the UNIQUE anchor.
    await getPool().query(
      `INSERT INTO memory_embeddings
         (id, memory_id, provider, model, dim, embedding, input_hash, embedded_at)
       VALUES ($1, $2, $3, $4, $5, $6::vector, $7, $8)
       ON CONFLICT (memory_id, provider, model) DO UPDATE SET
         dim = EXCLUDED.dim,
         embedding = EXCLUDED.embedding,
         input_hash = EXCLUDED.input_hash,
         embedded_at = EXCLUDED.embedded_at`,
      [generateUuid7(), record.memoryId, record.provider, record.model,
        record.dimensions, toVectorLiteral(record.vector), record.inputHash, record.embeddedAt],
    );
  }

  async findByIdentity(
    memoryId: string,
    provider: string,
    model: string,
  ): Promise<MemoryEmbeddingRecord | null> {
    const { rows } = await getPool().query(
      `SELECT memory_id, provider, model, dim, embedding::text AS embedding_text,
              input_hash, embedded_at
       FROM memory_embeddings
       WHERE memory_id = $1 AND provider = $2 AND model = $3`,
      [memoryId, provider, model],
    );
    const row = rows[0];
    if (!row) return null;
    return {
      memoryId: row.memory_id as string,
      provider: row.provider as string,
      model: row.model as string,
      dimensions: row.dim as number,
      // Parsed lazily by callers that need values; identity checks only need the hash.
      vector: parseVectorText(row.embedding_text as string),
      inputHash: row.input_hash as string,
      embeddedAt: (row.embedded_at as Date).toISOString(),
    };
  }

  async searchSimilar(
    vector: number[],
    filter: EmbeddingSearchFilter,
    limit: number,
    providerModel: { provider: string; model: string },
  ): Promise<EmbeddingSearchHit[]> {
    const clauses: string[] = ['e.provider = $2', 'e.model = $3'];
    const params: unknown[] = [toVectorLiteral(vector), providerModel.provider, providerModel.model];
    let next = 4;
    const bind = (value: unknown): string => {
      params.push(value);
      return `$${next++}`;
    };

    if (!filter.statuses || filter.statuses.length === 0) {
      // Retrieval defaults to active-only when no status filter is supplied.
      clauses.push(`m.status = ${bind('active')}`);
    } else {
      clauses.push(`m.status = ANY(${bind(filter.statuses)})`);
    }
    if (filter.projectId !== undefined) {
      // null selects global memories only.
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

    const limitParam = bind(limit);
    const sql = `
      SELECT e.memory_id,
             1 - (e.embedding <=> $1::vector) AS similarity,
             e.provider,
             e.model
      FROM memory_embeddings e
      JOIN memories m ON m.id = e.memory_id
      WHERE ${clauses.join(' AND ')}
      ORDER BY similarity DESC,
               COALESCE(m.knowledge_effective_at, m.created_at) DESC,
               m.id ASC
      LIMIT ${limitParam}`;

    const { rows } = await getPool().query(sql, params);
    return rows.map((row) => ({
      memoryId: row.memory_id as string,
      similarity: Number(row.similarity),
      provider: row.provider as string,
      model: row.model as string,
    }));
  }

  async getStats(providerModel: { provider: string; model: string }): Promise<{ embeddedMemories: number }> {
    const { rows } = await getPool().query<{ count: string }>(
      'SELECT count(*)::text AS count FROM memory_embeddings WHERE provider = $1 AND model = $2',
      [providerModel.provider, providerModel.model],
    );
    return { embeddedMemories: Number(rows[0]?.count ?? 0) };
  }

  async listMemoriesMissingEmbedding(
    providerModel: { provider: string; model: string },
    limit: number,
  ): Promise<string[]> {
    const { rows } = await getPool().query<{ id: string }>(
      `SELECT m.id FROM memories m
       LEFT JOIN memory_embeddings e
         ON e.memory_id = m.id AND e.provider = $1 AND e.model = $2
       WHERE e.memory_id IS NULL
       ORDER BY m.created_at
       LIMIT $3`,
      [providerModel.provider, providerModel.model, limit],
    );
    return rows.map((row) => row.id);
  }

  async listAllMemoryIds(limit: number): Promise<string[]> {
    const { rows } = await getPool().query<{ id: string }>(
      'SELECT id FROM memories ORDER BY created_at LIMIT $1',
      [limit],
    );
    return rows.map((row) => row.id);
  }
}

function parseVectorText(text: string): number[] {
  return text
    .slice(1, -1)
    .split(',')
    .map((component) => Number(component));
}
