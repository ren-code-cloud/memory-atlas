/**
 * PostgreSQL adapter for memory reuse feedback.
 *
 * Implements the MemoryReuseFeedbackRepository port. Evidence only: every
 * write touches memory_reuse_feedback; canonical state is structurally beyond
 * this adapter's reach.
 */
import type {
  MemoryReuseFeedbackRecord,
  MemoryReuseFeedbackRepository,
} from '../../../application/ports';
import { getPool } from '../connection';
import { generateUuid7 } from '../../uuid7';

export class PostgresMemoryReuseFeedbackRepository implements MemoryReuseFeedbackRepository {
  async insert(record: MemoryReuseFeedbackRecord): Promise<void> {
    await getPool().query(
      `INSERT INTO memory_reuse_feedback
         (id, memory_id, session_id, outcome, reuse_action, actor, note, applicability_status, created_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)`,
      [record.id, record.memoryId, record.sessionId, record.outcome, record.reuseAction,
        record.actor, record.note ?? null, record.applicabilityStatus ?? null, record.createdAt],
    );
  }

  async listForMemory(memoryId: string): Promise<MemoryReuseFeedbackRecord[]> {
    const { rows } = await getPool().query(
      `SELECT id, memory_id, session_id, outcome, reuse_action, actor, note,
              applicability_status, created_at
       FROM memory_reuse_feedback
       WHERE memory_id = $1
       ORDER BY created_at DESC, id ASC`,
      [memoryId],
    );
    return rows.map((row) => ({
      id: row.id as string,
      memoryId: row.memory_id as string,
      sessionId: row.session_id as string,
      outcome: row.outcome as MemoryReuseFeedbackRecord['outcome'],
      reuseAction: row.reuse_action as MemoryReuseFeedbackRecord['reuseAction'],
      actor: row.actor as MemoryReuseFeedbackRecord['actor'],
      note: (row.note as string | null) ?? undefined,
      applicabilityStatus: (row.applicability_status as MemoryReuseFeedbackRecord['applicabilityStatus'] | null) ?? undefined,
      createdAt: (row.created_at as Date).toISOString(),
    }));
  }
}

/** Id preserved for house style: application-generated UUIDv7. */
export function newReuseFeedbackId(): string {
  return generateUuid7();
}
