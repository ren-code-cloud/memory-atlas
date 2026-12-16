import type {
  TopicCandidateListFilter,
  TopicCandidateRecord,
  TopicCandidateReviewEvent,
  TopicCandidateRepository,
  TopicCandidateStatus,
} from '../../../application/ports';
import { getPool } from '../connection';

const UNDECIDED = ['discovered', 'awaiting_review', 'in_review'];

function rowToCandidate(row: Record<string, unknown>): TopicCandidateRecord {
  const range = (row.source_sequence_range as { first?: unknown; last?: unknown } | null) ?? {};
  return {
    id: row.id as string,
    projectId: (row.project_id as string | null) ?? null,
    sessionId: row.session_id as string,
    taskId: (row.task_id as string | null) ?? null,
    candidateFingerprint: row.candidate_fingerprint as string,
    title: row.title as string,
    summary: row.summary as string,
    ...((row.why_discussed as string | null) == null ? {} : { whyDiscussed: row.why_discussed as string }),
    ...((row.why_needed as string | null) == null ? {} : { whyNeeded: row.why_needed as string }),
    ...((row.why_important as string | null) == null ? {} : { whyImportant: row.why_important as string }),
    ...((row.confidence as number | null) == null ? {} : { confidence: row.confidence as number }),
    ...((row.knowledge_hash as string | null) == null ? {} : { knowledgeHash: row.knowledge_hash as string }),
    ...((row.document_hash as string | null) == null ? {} : { documentHash: row.document_hash as string }),
    sourceRecordIds: (row.source_record_ids as string[] | null) ?? [],
    sourceSequenceRange: {
      first: typeof range.first === 'number' ? range.first : -1,
      last: typeof range.last === 'number' ? range.last : -1,
    },
    coverage: (row.coverage as Record<string, unknown> | null) ?? {},
    status: row.status as TopicCandidateStatus,
    createdAt: (row.created_at as Date).toISOString(),
    updatedAt: (row.updated_at as Date).toISOString(),
  };
}

function rowToReview(row: Record<string, unknown>): TopicCandidateReviewEvent {
  return {
    id: row.id as string,
    candidateId: row.candidate_id as string,
    fromStatus: row.from_status as TopicCandidateStatus,
    toStatus: row.to_status as TopicCandidateStatus,
    ...((row.actor as string | null) == null ? {} : { actor: row.actor as string }),
    ...((row.note as string | null) == null ? {} : { note: row.note as string }),
    createdAt: (row.created_at as Date).toISOString(),
  };
}

export class PostgresTopicCandidateRepository implements TopicCandidateRepository {
  async insert(candidate: TopicCandidateRecord): Promise<void> {
    await getPool().query(
      `INSERT INTO atlas_topic_candidates
        (id, project_id, session_id, task_id, candidate_fingerprint,
         title, summary, why_discussed, why_needed, why_important,
         confidence, knowledge_hash, document_hash,
         source_record_ids, source_sequence_range, coverage,
         status, created_at, updated_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
               $11, $12, $13, $14::jsonb, $15::jsonb, $16::jsonb, $17, $18, $19)`,
      [candidate.id, candidate.projectId, candidate.sessionId, candidate.taskId,
        candidate.candidateFingerprint, candidate.title, candidate.summary,
        candidate.whyDiscussed ?? null, candidate.whyNeeded ?? null, candidate.whyImportant ?? null,
        candidate.confidence ?? null, candidate.knowledgeHash ?? null, candidate.documentHash ?? null,
        JSON.stringify(candidate.sourceRecordIds),
        JSON.stringify(candidate.sourceSequenceRange),
        JSON.stringify(candidate.coverage),
        candidate.status, candidate.createdAt, candidate.updatedAt],
    );
  }

  async findByFingerprint(fingerprint: string): Promise<TopicCandidateRecord | null> {
    const { rows } = await getPool().query(
      'SELECT * FROM atlas_topic_candidates WHERE candidate_fingerprint = $1',
      [fingerprint],
    );
    const row = rows[0];
    return row ? rowToCandidate(row) : null;
  }

  async getById(id: string): Promise<TopicCandidateRecord | null> {
    const { rows } = await getPool().query(
      'SELECT * FROM atlas_topic_candidates WHERE id = $1',
      [id],
    );
    const row = rows[0];
    return row ? rowToCandidate(row) : null;
  }

  async list(filter: TopicCandidateListFilter): Promise<TopicCandidateRecord[]> {
    const conditions: string[] = [];
    const params: unknown[] = [];
    if (filter.status !== undefined) {
      const statuses = filter.status === 'undecided'
        ? [...UNDECIDED]
        : Array.isArray(filter.status) ? [...filter.status] : [filter.status];
      if (statuses.length === 0) return [];
      const refs = statuses.map((status) => {
        params.push(status);
        return `$${params.length}`;
      });
      conditions.push(`status IN (${refs.join(', ')})`);
    }
    if (filter.projectId !== undefined) {
      if (filter.projectId === null) conditions.push('project_id IS NULL');
      else {
        params.push(filter.projectId);
        conditions.push(`project_id = $${params.length}`);
      }
    }
    if (filter.sessionId !== undefined) {
      params.push(filter.sessionId);
      conditions.push(`session_id = $${params.length}`);
    }
    if (filter.taskId !== undefined) {
      if (filter.taskId === null) conditions.push('task_id IS NULL');
      else {
        params.push(filter.taskId);
        conditions.push(`task_id = $${params.length}`);
      }
    }
    const limit = filter.limit === undefined ? 100
      : Math.min(Math.max(Math.floor(filter.limit), 1), 500);
    params.push(limit);
    const { rows } = await getPool().query(
      `SELECT * FROM atlas_topic_candidates
       ${conditions.length > 0 ? `WHERE ${conditions.join(' AND ')}` : ''}
       ORDER BY created_at ASC, id ASC
       LIMIT $${params.length}`,
      params,
    );
    return rows.map(rowToCandidate);
  }

  async transitionReview(
    id: string,
    fromStatuses: TopicCandidateStatus[],
    toStatus: TopicCandidateStatus,
    updatedAt: string,
  ): Promise<TopicCandidateRecord | null> {
    if (fromStatuses.length === 0) return null;
    const { rows } = await getPool().query(
      `UPDATE atlas_topic_candidates SET status = $2, updated_at = $3
       WHERE id = $1 AND status = ANY($4::text[])
       RETURNING *`,
      [id, toStatus, updatedAt, fromStatuses],
    );
    const row = rows[0];
    return row ? rowToCandidate(row) : null;
  }

  async associateTask(id: string, taskId: string | null, updatedAt: string): Promise<TopicCandidateRecord | null> {
    const { rows } = await getPool().query(
      `UPDATE atlas_topic_candidates SET task_id = $2, updated_at = $3
       WHERE id = $1 AND status = ANY($4::text[])
       RETURNING *`,
      [id, taskId, updatedAt, UNDECIDED],
    );
    const row = rows[0];
    return row ? rowToCandidate(row) : null;
  }

  async appendReview(event: TopicCandidateReviewEvent): Promise<void> {
    await getPool().query(
      `INSERT INTO atlas_topic_candidate_reviews
        (id, candidate_id, from_status, to_status, actor, note, created_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [event.id, event.candidateId, event.fromStatus, event.toStatus,
        event.actor ?? null, event.note ?? null, event.createdAt],
    );
  }

  async listReviews(candidateId: string): Promise<TopicCandidateReviewEvent[]> {
    const { rows } = await getPool().query(
      `SELECT id, candidate_id, from_status, to_status, actor, note, created_at
       FROM atlas_topic_candidate_reviews
       WHERE candidate_id = $1 ORDER BY created_at ASC, id ASC`,
      [candidateId],
    );
    return rows.map(rowToReview);
  }
}
