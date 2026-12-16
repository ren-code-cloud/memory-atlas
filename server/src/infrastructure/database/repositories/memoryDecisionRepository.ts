/**
 * PostgreSQL adapter for human memory decisions.
 *
 * Implements the MemoryDecisionRepository port. Audit only: every write
 * touches memory_decisions; canonical mutation happens elsewhere.
 */
import type {
  MemoryDecisionRecord,
  MemoryDecisionRepository,
} from '../../../application/ports';
import { ConflictError } from '../../../application/errors';
import { jsonEquivalent } from '../../../application/services/jsonComparison';
import { getPool } from '../connection';
import { generateUuid7 } from '../../uuid7';

export class PostgresMemoryDecisionRepository implements MemoryDecisionRepository {
  async insert(record: MemoryDecisionRecord): Promise<void> {
    await getPool().query(
      `INSERT INTO memory_decisions
         (id, candidate_id, session_id, external_ref, decision, actor, note, memory_id,
          proposal_json, proposal_context, proposal_version, presented_at, decided_at, created_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10::jsonb, $11, $12, $13, $14)`,
      [record.id, record.candidateId, record.sessionId ?? null, record.externalRef ?? null,
        record.decision, record.actor, record.note ?? null, record.memoryId ?? null,
        record.proposal === undefined ? null : JSON.stringify(record.proposal),
        record.proposalContext === undefined ? null : JSON.stringify(record.proposalContext),
        record.proposalVersion ?? null, record.presentedAt ?? null, record.decidedAt ?? null, record.createdAt],
    );
  }

  async registerExternalProposal(record: MemoryDecisionRecord): Promise<MemoryDecisionRecord> {
    if (record.decision !== 'pending' || !record.externalRef || !record.proposal || !record.proposalContext ||
        record.actor !== 'human') throw new ConflictError('invalid pending proposal record');
    const pool = getPool();
    const client = await pool.connect();
    try {
      await client.query('BEGIN');
      const existing = await client.query(
        `SELECT * FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2 FOR UPDATE`,
        [record.externalRef, record.candidateId],
      );
      if (existing.rows[0]) {
        const found = rowToDecision(existing.rows[0]);
        // Value comparison, not key-order-sensitive stringify: the row came
        // back from jsonb with re-sorted keys.
        if (!jsonEquivalent(found.proposal, record.proposal) ||
            !jsonEquivalent(found.proposalContext, record.proposalContext)) {
          throw new ConflictError('proposal identity already exists with different content or context');
        }
        await client.query('COMMIT');
        return found;
      }

      const pending = await client.query(
        `SELECT candidate_id, proposal_context FROM memory_decisions
         WHERE split_part(external_ref, '/task/', 1) = split_part($1, '/task/', 1)
           AND decision = 'pending' FOR UPDATE`,
        [record.externalRef],
      );
      if (pending.rows.length > 0) {
        const supersedes = (record.proposalContext as Record<string, unknown>).supersedesCandidateId;
        if (supersedes !== pending.rows[0].candidate_id) {
          throw new ConflictError('another proposal is pending for this OpenCode task');
        }
        await client.query(
          `UPDATE memory_decisions SET decision = 'superseded', decided_at = now(),
             note = 'Replaced by a materially revised proposal'
           WHERE split_part(external_ref, '/task/', 1) = split_part($1, '/task/', 1)
             AND candidate_id = $2 AND decision = 'pending'`,
          [record.externalRef, pending.rows[0].candidate_id],
        );
      }
      const versionResult = await client.query<{ version: number | null }>(
        `SELECT max(proposal_version)::int AS version FROM memory_decisions WHERE external_ref = $1`,
        [record.externalRef],
      );
      const version = (versionResult.rows[0]?.version ?? 0) + 1;
      const created = { ...record, proposalVersion: version };
      await client.query(
        `INSERT INTO memory_decisions
          (id, candidate_id, external_ref, decision, actor, proposal_json, proposal_context,
           proposal_version, created_at)
         VALUES ($1, $2, $3, 'pending', 'human', $4::jsonb, $5::jsonb, $6, $7)`,
        [created.id, created.candidateId, created.externalRef, JSON.stringify(created.proposal),
          JSON.stringify(created.proposalContext), version, created.createdAt],
      );
      await client.query('COMMIT');
      return created;
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async markExternalProposalPresented(externalRef: string, candidateId: string, proposalVersion: number): Promise<boolean> {
    const result = await getPool().query(
      `UPDATE memory_decisions SET presented_at = now()
       WHERE external_ref = $1 AND candidate_id = $2 AND proposal_version = $3 AND decision = 'pending'`,
      [externalRef, candidateId, proposalVersion],
    );
    return result.rowCount === 1;
  }

  async listPendingForExternalSession(sessionId: string): Promise<MemoryDecisionRecord[]> {
    const prefix = `opencode://session/${encodeURIComponent(sessionId)}/task/`;
    const { rows } = await getPool().query(
      `SELECT * FROM memory_decisions
       WHERE left(external_ref, char_length($1)) = $1 AND decision = 'pending'
       ORDER BY created_at DESC, id ASC`,
      [prefix],
    );
    return rows.map(rowToDecision);
  }

  async settleExternalProposal(record: MemoryDecisionRecord, expectedVersion: number): Promise<MemoryDecisionRecord | null> {
    const { rows } = await getPool().query(
      `UPDATE memory_decisions SET decision = $4, note = $5, decided_at = $6
       WHERE external_ref = $1 AND candidate_id = $2 AND proposal_version = $3 AND decision = 'pending'
       RETURNING *`,
      [record.externalRef, record.candidateId, expectedVersion, record.decision,
        record.note ?? null, record.decidedAt ?? new Date().toISOString()],
    );
    return rows[0] ? rowToDecision(rows[0]) : null;
  }

  async expirePendingProposal(id: string, decidedAt: string): Promise<MemoryDecisionRecord | null> {
    const { rows } = await getPool().query(
      `UPDATE memory_decisions SET decision = 'expired', decided_at = $2
       WHERE id = $1 AND decision = 'pending'
       RETURNING *`,
      [id, decidedAt],
    );
    return rows[0] ? rowToDecision(rows[0]) : null;
  }

  async listPendingExternal(limit: number): Promise<MemoryDecisionRecord[]> {
    const { rows } = await getPool().query(
      `SELECT * FROM memory_decisions
       WHERE decision = 'pending'
       ORDER BY created_at ASC, id ASC
       LIMIT $1`,
      [limit],
    );
    return rows.map(rowToDecision);
  }

  async listForSession(sessionId: string): Promise<MemoryDecisionRecord[]> {
    const { rows } = await getPool().query(
      `SELECT *
       FROM memory_decisions
       WHERE session_id = $1
       ORDER BY created_at DESC, id ASC`,
      [sessionId],
    );
    return rows.map(rowToDecision);
  }

  async listForExternalRef(externalRef: string): Promise<MemoryDecisionRecord[]> {
    const { rows } = await getPool().query(
      `SELECT *
       FROM memory_decisions
       WHERE external_ref = $1
       ORDER BY created_at DESC, id ASC`,
      [externalRef],
    );
    return rows.map(rowToDecision);
  }
}

function rowToDecision(row: Record<string, unknown>): MemoryDecisionRecord {
  const proposal = row.proposal_json as MemoryDecisionRecord['proposal'] | null;
  const context = row.proposal_context as Record<string, unknown> | null;
  return {
    id: row.id as string,
    candidateId: row.candidate_id as string,
    ...(row.session_id == null ? {} : { sessionId: row.session_id as string }),
    ...(row.external_ref == null ? {} : { externalRef: row.external_ref as string }),
    decision: row.decision as MemoryDecisionRecord['decision'],
    actor: row.actor as MemoryDecisionRecord['actor'],
    note: (row.note as string | null) ?? undefined,
    memoryId: (row.memory_id as string | null) ?? undefined,
    ...(proposal == null ? {} : { proposal }),
    ...(context == null ? {} : { proposalContext: context }),
    proposalVersion: (row.proposal_version as number | null) ?? undefined,
    presentedAt: row.presented_at == null ? undefined : new Date(row.presented_at as string | Date).toISOString(),
    decidedAt: row.decided_at == null ? undefined : new Date(row.decided_at as string | Date).toISOString(),
    createdAt: new Date(row.created_at as string | Date).toISOString(),
  };
}

export function newMemoryDecisionId(): string {
  return generateUuid7();
}
