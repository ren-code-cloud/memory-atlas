import type {
  TaskRecord,
  TaskRepository,
  TaskSessionLink,
} from '../../../application/ports';
import { getPool } from '../connection';

function rowToTask(row: Record<string, unknown>): TaskRecord {
  return {
    id: row.id as string,
    projectId: (row.project_id as string | null) ?? null,
    originSessionId: row.origin_session_id as string,
    seqFirst: row.seq_first as number,
    seqLastExclusive: row.seq_last_exclusive as number,
    fingerprint: row.fingerprint as string,
    fingerprintVersion: row.fingerprint_version as string,
    ...((row.assessment_fingerprint as string | null) == null
      ? {} : { assessmentFingerprint: row.assessment_fingerprint as string }),
    ...((row.assessment_version as number | null) == null
      ? {} : { assessmentVersion: row.assessment_version as number }),
    signals: (row.signals as string[] | null) ?? [],
    reportedOutcome: row.reported_outcome as TaskRecord['reportedOutcome'],
    ...((row.objective as string | null) == null
      ? {} : { objective: row.objective as string }),
    status: row.status as TaskRecord['status'],
    evidence: (row.evidence as TaskRecord['evidence'] | null) ?? {},
    ...((row.parent_task_id as string | null) == null
      ? {} : { parentTaskId: row.parent_task_id as string }),
    createdAt: (row.created_at as Date).toISOString(),
    updatedAt: (row.updated_at as Date).toISOString(),
  };
}

export class PostgresTaskRepository implements TaskRepository {
  async insert(task: TaskRecord): Promise<void> {
    await getPool().query(
      `INSERT INTO atlas_tasks
        (id, project_id, origin_session_id, seq_first, seq_last_exclusive,
         fingerprint, fingerprint_version, assessment_fingerprint, assessment_version,
         signals, reported_outcome, objective, status, evidence,
         parent_task_id, created_at, updated_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11, $12, $13, $14::jsonb, $15, $16, $17)`,
      [task.id, task.projectId, task.originSessionId, task.seqFirst, task.seqLastExclusive,
        task.fingerprint, task.fingerprintVersion,
        task.assessmentFingerprint ?? null, task.assessmentVersion ?? null,
        JSON.stringify(task.signals), task.reportedOutcome, task.objective ?? null,
        task.status, JSON.stringify(task.evidence),
        task.parentTaskId ?? null, task.createdAt, task.updatedAt],
    );
  }

  async findByFingerprint(fingerprint: string): Promise<TaskRecord | null> {
    const { rows } = await getPool().query(
      'SELECT * FROM atlas_tasks WHERE fingerprint = $1',
      [fingerprint],
    );
    const row = rows[0];
    return row ? rowToTask(row) : null;
  }

  async getById(id: string): Promise<TaskRecord | null> {
    const { rows } = await getPool().query(
      'SELECT * FROM atlas_tasks WHERE id = $1',
      [id],
    );
    const row = rows[0];
    return row ? rowToTask(row) : null;
  }

  async insertLink(link: Omit<TaskSessionLink, 'createdAt'>): Promise<TaskSessionLink> {
    const { rows } = await getPool().query(
      `INSERT INTO atlas_task_sessions (task_id, session_id, role)
       VALUES ($1, $2, $3)
       ON CONFLICT (task_id, session_id) DO UPDATE SET role = EXCLUDED.role
       RETURNING task_id, session_id, role, created_at`,
      [link.taskId, link.sessionId, link.role],
    );
    const row = rows[0];
    return {
      taskId: row.task_id as string,
      sessionId: row.session_id as string,
      role: row.role as TaskSessionLink['role'],
      createdAt: (row.created_at as Date).toISOString(),
    };
  }

  async listLinks(taskId: string): Promise<TaskSessionLink[]> {
    const { rows } = await getPool().query(
      `SELECT task_id, session_id, role, created_at FROM atlas_task_sessions
       WHERE task_id = $1 ORDER BY created_at ASC, session_id ASC`,
      [taskId],
    );
    return rows.map((row) => ({
      taskId: row.task_id as string,
      sessionId: row.session_id as string,
      role: row.role as TaskSessionLink['role'],
      createdAt: (row.created_at as Date).toISOString(),
    }));
  }
  async transitionFromActive(
    id: string,
    toStatus: 'completed' | 'abandoned',
    updatedAt: string,
  ): Promise<TaskRecord | null> {
    const { rows } = await getPool().query(
      `UPDATE atlas_tasks SET status = $2, updated_at = $3
       WHERE id = $1 AND status = 'active'
       RETURNING *`,
      [id, toStatus, updatedAt],
    );
    const row = rows[0];
    return row ? rowToTask(row) : null;
  }

  /**
   * Additive evidence merge for explicit lifecycle calls. Unions the stored
   * evidence arrays with the supplied ids (deduplicated); never removes.
   */
  async mergeEvidence(
    id: string,
    evidence: { recordIds: string[]; memoryIds: string[]; decisionCandidateIds: string[] },
  ): Promise<TaskRecord | null> {
    const { rows } = await getPool().query(
      `UPDATE atlas_tasks SET
         evidence = jsonb_build_object(
           'recordIds', (SELECT COALESCE(jsonb_agg(DISTINCT value), '[]'::jsonb)
             FROM (SELECT jsonb_array_elements_text(COALESCE(evidence->'recordIds', '[]'::jsonb)) AS value
                   UNION SELECT unnest($2::text[])) AS merged),
           'memoryIds', (SELECT COALESCE(jsonb_agg(DISTINCT value), '[]'::jsonb)
             FROM (SELECT jsonb_array_elements_text(COALESCE(evidence->'memoryIds', '[]'::jsonb)) AS value
                   UNION SELECT unnest($3::text[])) AS merged),
           'decisionCandidateIds', (SELECT COALESCE(jsonb_agg(DISTINCT value), '[]'::jsonb)
             FROM (SELECT jsonb_array_elements_text(COALESCE(evidence->'decisionCandidateIds', '[]'::jsonb)) AS value
                   UNION SELECT unnest($4::text[])) AS merged)
         ),
         updated_at = $5
       WHERE id = $1
       RETURNING *`,
      [id, evidence.recordIds, evidence.memoryIds, evidence.decisionCandidateIds, new Date().toISOString()],
    );
    const row = rows[0];
    return row ? rowToTask(row) : null;
  }
}
