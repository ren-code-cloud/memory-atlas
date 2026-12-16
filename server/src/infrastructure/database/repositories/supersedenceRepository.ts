import type { MemoryRelationship } from '../../../../../src/domain';
import { RELATIONSHIP_META } from '../../../../../src/domain';
import type { SupersedenceOperations } from '../../../application/ports';
import { getPool } from '../connection';

/**
 * Symmetric types are stored in canonical uuid order (mirrors the database
 * CHECK so UNIQUE also rejects reversed duplicates). Shared rule with
 * relationshipRepository; kept local to avoid cross-adapter imports.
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

export class PostgresSupersedenceRepository implements SupersedenceOperations {
  async applySupersedence(relationship: MemoryRelationship, predecessorMemoryId: string): Promise<void> {
    if (relationship.type !== 'supersedes') {
      throw new Error('applySupersedence requires a supersedes relationship');
    }
    const edge = canonicalize(relationship);
    const client = await getPool().connect();
    try {
      await client.query('BEGIN');
      await client.query(
        `INSERT INTO memory_relationships
           (id, source_memory_id, target_memory_id, type, origin, confidence, note, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)`,
        [edge.id, edge.sourceMemoryId, edge.targetMemoryId, edge.type, edge.origin,
          edge.confidence, edge.note ?? null, edge.createdAt],
      );
      // Lifecycle flip is guarded: only an ACTIVE predecessor may be superseded.
      // Any other current state rolls the whole operation back.
      const result = await client.query(
        `UPDATE memories SET status = 'superseded', updated_at = now()
         WHERE id = $1 AND status = 'active'`,
        [predecessorMemoryId],
      );
      if ((result.rowCount ?? 0) !== 1) {
        throw new Error(
          `Predecessor ${predecessorMemoryId} is not active; supersedence rejected`,
        );
      }
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }
}
