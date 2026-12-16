/** Validates and stores captured sessions without creating Memory. */
import {
  validateRawRecord,
  validateRecordOrder,
  validateSession,
  type RawRecord,
  type Session,
} from '../../../../src/domain';
import type { MemoryAtlasStore } from '../ports';
import { ConflictError, DomainValidationError, NotFoundError, ValidationError } from '../errors';

export interface IngestSessionInput {
  session: Session;
  records: RawRecord[];
}

export interface IngestSessionResult {
  session: Session;
  records: RawRecord[];
}

export class SessionIngestionService {
  constructor(private readonly store: MemoryAtlasStore) {}

  async ingest(input: IngestSessionInput): Promise<IngestSessionResult> {
    const { session, records } = input;

    const violations = [
      ...validateSession(session),
      ...records.flatMap((record) => {
        if (record.sessionId !== session.id) {
          return [{
            entity: 'raw_record' as const,
            entityId: record.id,
            rule: 'session-consistency',
            detail: 'record belongs to a different session',
          }];
        }
        return validateRawRecord(record);
      }),
      ...validateRecordOrder(records),
    ];
    if (violations.length > 0) {
      throw new DomainValidationError('Session ingestion failed domain validation', violations);
    }

    if (session.projectId !== null) {
      const project = await this.store.projects.getById(session.projectId);
      if (!project) throw new ValidationError(`Unknown project: ${session.projectId}`);
    }
    await this.assertSessionDoesNotExist(session.id);

    await this.store.sessions.createWithRecords(session, records);
    return { session, records };
  }

  /** Advances the understanding pipeline: pending -> understood | failed. */
  async recordUnderstanding(
    sessionId: string,
    status: 'understood' | 'failed',
    summary?: string,
  ): Promise<Session> {
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    if (status === 'failed' && !summary) {
      throw new ValidationError('A failed understanding requires a summary explaining why');
    }
    // Legal pipeline moves only (domain-owned rule; DB stores the value).
    if (
      session.understandingStatus === 'understood' ||
      session.understandingStatus === 'failed'
    ) {
      throw new ConflictError(
        `Session understanding already '${session.understandingStatus}'; terminal states are immutable`,
      );
    }
    if (status === 'understood' && summary) {
      await this.store.sessions.setUnderstandingStatus(sessionId, status, summary);
    } else {
      await this.store.sessions.setUnderstandingStatus(sessionId, status);
    }
    const updated = await this.store.sessions.getById(sessionId);
    return updated!;
  }

  async getSessionWithRecords(sessionId: string): Promise<{ session: Session; records: RawRecord[] }> {
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    const records = await this.store.rawRecords.listBySession(sessionId);
    return { session, records };
  }

  private async assertSessionDoesNotExist(sessionId: string): Promise<void> {
    const existing = await this.store.sessions.getById(sessionId);
    if (existing) {
      throw new ConflictError(`Session "${sessionId}" already exists`);
    }
  }
}
