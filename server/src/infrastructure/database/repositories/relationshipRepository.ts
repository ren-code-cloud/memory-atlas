import type { MemoryRelationship } from '../../../../../src/domain';
import { RELATIONSHIP_META } from '../../../../../src/domain';
import type { RelationshipRepository } from '../../../application/ports';
import { getPool } from '../connection';
import { rowToRelationship } from '../mappers';

/**
 * Symmetric relationship types are stored in canonical uuid order
 * (smaller id first). This matches the database CHECK constraint so the
 * UNIQUE(source, target, type) index also rejects reversed duplicates.
 */
function canonicalize(relationship: MemoryRelationship): MemoryRelationship {
  if (!RELATIONSHIP_META[relationship.type].symmetric) return relationship;
  if (relationship.sourceMemoryId <= relationship.targetMemoryId) return relationship;
  return {
    ...relationship,
    sourceMemoryId: relationship.targetMemoryId,
    targetMemoryId: relationship.sourceMemoryId,
  };
}

export class PostgresRelationshipRepository implements RelationshipRepository {
  async create(input: MemoryRelationship): Promise<void> {
    const relationship = canonicalize(input);
    await getPool().query(
      `INSERT INTO memory_relationships
         (id, source_memory_id, target_memory_id, type, origin, confidence, note, created_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8)`,
      [relationship.id, relationship.sourceMemoryId, relationship.targetMemoryId,
        relationship.type, relationship.origin, relationship.confidence,
        relationship.note ?? null, relationship.createdAt],
    );
  }

  async listForMemory(
    memoryId: string,
  ): Promise<{ outgoing: MemoryRelationship[]; incoming: MemoryRelationship[] }> {
    const pool = getPool();
    const [outgoingResult, incomingResult] = await Promise.all([
      pool.query('SELECT * FROM memory_relationships WHERE source_memory_id = $1', [memoryId]),
      pool.query('SELECT * FROM memory_relationships WHERE target_memory_id = $1', [memoryId]),
    ]);
    return {
      outgoing: outgoingResult.rows.map(rowToRelationship),
      incoming: incomingResult.rows.map(rowToRelationship),
    };
  }

  async listAll(): Promise<MemoryRelationship[]> {
    const { rows } = await getPool()
      .query('SELECT * FROM memory_relationships ORDER BY created_at');
    return rows.map(rowToRelationship);
  }
}
