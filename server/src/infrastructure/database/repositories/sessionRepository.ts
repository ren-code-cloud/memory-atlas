import type { Pool, PoolClient } from 'pg';
import type { ProjectId, RawRecord, Session, SessionId } from '../../../../../src/domain';
import type { RawRecordRepository, SessionRepository } from '../../../application/ports';
import { getPool } from '../connection';
import { rowToRawRecord, rowToSession } from '../mappers';

type QueryClient = Pool | PoolClient;

async function insertSession(client: QueryClient, session: Session): Promise<void> {
  await client.query(
    `INSERT INTO sessions
       (id, project_id, title, kind, started_at, ended_at,
        understanding_status, summary, origin_tool)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)`,
    [session.id, session.projectId, session.title, session.kind,
      session.startedAt, session.endedAt ?? null, session.understandingStatus,
      session.summary ?? null, session.originTool ?? null],
  );
}

async function insertRecords(client: QueryClient, records: RawRecord[]): Promise<void> {
  for (const record of records) {
    await client.query(
      `INSERT INTO raw_records (id, session_id, sequence, kind, author, content, occurred_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [record.id, record.sessionId, record.sequence, record.kind,
        record.author, record.content, record.occurredAt],
    );
  }
}

export class PostgresSessionRepository implements SessionRepository {
  async create(session: Session): Promise<void> {
    await insertSession(getPool(), session);
  }

  async createWithRecords(session: Session, records: RawRecord[]): Promise<void> {
    const pool = getPool();
    const client = await pool.connect();
    try {
      await client.query('BEGIN');
      await insertSession(client, session);
      await insertRecords(client, records);
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async setUnderstandingStatus(
    id: SessionId,
    status: 'understood' | 'failed',
    summary?: string,
  ): Promise<void> {
    const result = await getPool().query(
      `UPDATE sessions SET understanding_status = $2, summary = COALESCE($3, summary)
       WHERE id = $1`,
      [id, status, summary ?? null],
    );
    if (result.rowCount === 0) throw new Error(`Unknown session: ${id}`);
  }

  async getById(id: SessionId): Promise<Session | null> {
    const { rows } = await getPool().query('SELECT * FROM sessions WHERE id = $1', [id]);
    return rows[0] ? rowToSession(rows[0]) : null;
  }

  async listByProject(projectId: ProjectId | null): Promise<Session[]> {
    const { rows } = await getPool().query(
      projectId === null
        ? 'SELECT * FROM sessions WHERE project_id IS NULL ORDER BY started_at'
        : 'SELECT * FROM sessions WHERE project_id = $1 ORDER BY started_at',
      projectId === null ? [] : [projectId],
    );
    return rows.map(rowToSession);
  }

  /** Newest-first session listing. */
  async listRecent(limit: number): Promise<Session[]> {
    const bounded = Math.max(1, Math.min(200, Math.floor(limit)));
    const { rows } = await getPool().query(
      'SELECT * FROM sessions ORDER BY started_at DESC LIMIT $1',
      [bounded],
    );
    return rows.map(rowToSession);
  }
}

export class PostgresRawRecordRepository implements RawRecordRepository {
  async createMany(records: RawRecord[]): Promise<void> {
    if (records.length === 0) return;
    const pool = getPool();
    const client = await pool.connect();
    try {
      await client.query('BEGIN');
      await insertRecords(client, records);
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async listBySession(sessionId: SessionId): Promise<RawRecord[]> {
    const { rows } = await getPool().query(
      'SELECT * FROM raw_records WHERE session_id = $1 ORDER BY sequence',
      [sessionId],
    );
    return rows.map(rowToRawRecord);
  }
}
