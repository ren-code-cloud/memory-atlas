/**
 * Ordered in-memory capture buffer for one agent-capture session.
 *
 * Canonical events are appended as real turns happen; domain validators run
 * at finalize time so nothing non-conforming can reach ingestion. Records use
 * kind='message' with authors 'human' | 'agent' | 'system'; system notes
 * record only observed failures. Agent identity rides on Session.originTool.
 */
import {
  validateRawRecord,
  validateRecordOrder,
  validateSession,
  type RawRecord,
  type Session,
} from '../../../../src/domain';

export type CaptureAuthor = 'human' | 'agent' | 'system';

export interface CapturedTurn {
  author: CaptureAuthor;
  content: string;
  occurredAt: string;
}

export interface CapturePayload {
  session: Session;
  records: RawRecord[];
}

export class CaptureBuffer {
  private readonly turns: CapturedTurn[] = [];

  constructor(
    readonly sessionId: string,
    readonly startedAt: string,
    private readonly originTool: string,
    private readonly newId: () => string,
  ) {}

  get turnCount(): number {
    return this.turns.length;
  }

  addTurn(author: CaptureAuthor, content: string, occurredAt: string): void {
    this.turns.push({ author, content, occurredAt });
  }

  /** Full atomic ingestion payload; endedAt reflects the last observed event. */
  toIngestionPayload(): CapturePayload {
    const records: RawRecord[] = this.turns.map((turn, index) => ({
      id: this.newId(),
      sessionId: this.sessionId,
      sequence: index,
      kind: 'message',
      author: turn.author,
      content: turn.content,
      occurredAt: turn.occurredAt,
    }));
    const firstHuman = this.turns.find((turn) => turn.author === 'human');
    const titleSource = (firstHuman?.content ?? `${this.originTool} session`).trim();
    const lastOccurredAt = this.turns[this.turns.length - 1]?.occurredAt ?? this.startedAt;
    const session: Session = {
      id: this.sessionId,
      projectId: null,
      title: titleSource.length > 80 ? `${titleSource.slice(0, 77)}...` : titleSource,
      kind: 'chat',
      startedAt: this.startedAt,
      endedAt: lastOccurredAt >= this.startedAt ? lastOccurredAt : this.startedAt,
      understandingStatus: 'pending',
      originTool: this.originTool,
    };
    return { session, records };
  }

  /**
   * Domain gate before anything leaves the wrapper. Returns violations;
   * an empty array means the payload satisfies the domain rules.
   */
  validationViolations(): ReturnType<typeof validateSession> {
    const { session, records } = this.toIngestionPayload();
    return [
      ...validateSession(session),
      ...records.flatMap((record) => validateRawRecord(record)),
      ...validateRecordOrder(records),
    ];
  }
}
